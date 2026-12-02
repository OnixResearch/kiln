use hmac::Mac as _;

#[cfg(test)]
mod tests;

type HmacSha256 = hmac::Hmac<sha2::Sha256>;

// HMAC verification avoids data-dependent byte comparison of bearer secrets.
pub(crate) struct TokenVerifier {
    key: HmacSha256,
    tag: Vec<u8>,
}

impl TokenVerifier {
    pub(crate) fn new(secret: &[u8]) -> Result<Self, String> {
        let key = HmacSha256::new_from_slice(secret)
            .map_err(|_| "credential admission failed".to_owned())?;
        let mut expected = key.clone();
        expected.update(secret);
        Ok(Self {
            key,
            tag: expected.finalize().into_bytes().to_vec(),
        })
    }

    pub(crate) fn matches(&self, candidate: &[u8]) -> bool {
        let mut actual = self.key.clone();
        actual.update(candidate);
        actual.verify_slice(&self.tag).is_ok()
    }
}

struct CachedFeedToken {
    verifier: TokenVerifier,
    fingerprint: Option<(std::time::SystemTime, u64, [u8; 32])>,
}

/// Feed token that reloads when the operator rotates its file.
pub(crate) struct FeedToken {
    path: std::path::PathBuf,
    cache: std::sync::Mutex<Option<CachedFeedToken>>,
}

impl FeedToken {
    fn new(path: std::path::PathBuf, verifier: TokenVerifier) -> Self {
        let fingerprint = file_fingerprint(&path);
        Self {
            path,
            cache: std::sync::Mutex::new(Some(CachedFeedToken {
                verifier,
                fingerprint,
            })),
        }
    }

    fn matches(&self, candidate: &[u8]) -> bool {
        let fingerprint = file_fingerprint(&self.path);
        let mut cache = self.cache.lock().ok();
        if let Some(cached) = cache.as_ref().and_then(|cache| cache.as_ref())
            && cached.fingerprint == fingerprint
        {
            return cached.verifier.matches(candidate);
        }
        match crate::cfgmodel::read_token(&self.path).and_then(|secret| TokenVerifier::new(&secret))
        {
            Ok(verifier) => {
                let is_matched = verifier.matches(candidate);
                if let Some(cache) = cache.as_mut() {
                    **cache = Some(CachedFeedToken {
                        verifier,
                        fingerprint,
                    });
                }
                is_matched
            }
            Err(_) => cache
                .as_ref()
                .and_then(|cache| cache.as_ref())
                .is_some_and(|cached| cached.verifier.matches(candidate)),
        }
    }
}

fn file_fingerprint(path: &std::path::Path) -> Option<(std::time::SystemTime, u64, [u8; 32])> {
    use std::io::Read as _;
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(4_097).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 4_096 {
        return None;
    }
    Some((modified, metadata.len(), *blake3::hash(&bytes).as_bytes()))
}

// r[impl kiln.web.authentication]
pub(crate) struct Credentials {
    operator: TokenVerifier,
    worker: TokenVerifier,
    viewers: Vec<(crate::access::Principal, TokenVerifier)>,
    proxy: Option<TokenVerifier>,
    feed: Option<FeedToken>,
    access: crate::access::AccessProfile,
}

impl Credentials {
    pub(crate) fn load(
        profile: &crate::profile::ServiceProfile,
        access: crate::access::AccessProfile,
    ) -> Result<Self, String> {
        access.admit()?;
        let operator =
            zeroize::Zeroizing::new(crate::cfgmodel::read_token(&profile.operator_token_file)?);
        let worker =
            zeroize::Zeroizing::new(crate::cfgmodel::read_token(&profile.worker_token_file)?);
        let feed = profile
            .feeds
            .as_ref()
            .map(|feeds| crate::cfgmodel::read_token(&feeds.token_file))
            .transpose()?
            .map(zeroize::Zeroizing::new);
        let mut secrets = Vec::with_capacity(4 + access.viewers.len());
        secrets.push(operator);
        secrets.push(worker);
        if let Some(feed) = &feed {
            secrets.push(feed.clone());
        }
        for viewer in &access.viewers {
            secrets.push(zeroize::Zeroizing::new(crate::cfgmodel::read_token(
                &viewer.token_file,
            )?));
        }
        if let Some(proxy) = &access.proxy {
            secrets.push(zeroize::Zeroizing::new(crate::cfgmodel::read_token(
                &proxy.credential_file,
            )?));
        }
        let mut verifiers: Vec<TokenVerifier> = Vec::with_capacity(secrets.len());
        for secret in &secrets {
            if verifiers.iter().any(|existing| existing.matches(secret)) {
                return Err("all role and proxy credentials must be distinct".into());
            }
            verifiers.push(TokenVerifier::new(secret)?);
        }
        Self::assemble(profile, access, verifiers)
    }

    fn assemble(
        profile: &crate::profile::ServiceProfile,
        access: crate::access::AccessProfile,
        verifiers: Vec<TokenVerifier>,
    ) -> Result<Self, String> {
        let mut verifiers = verifiers.into_iter();
        let operator = verifiers.next().ok_or("operator credential unavailable")?;
        let worker = verifiers.next().ok_or("worker credential unavailable")?;
        let feed_path = profile.feeds.as_ref().map(|feeds| feeds.token_file.clone());
        let feed = match feed_path {
            Some(path) => Some(FeedToken::new(
                path,
                verifiers.next().ok_or("feed credential unavailable")?,
            )),
            None => None,
        };
        let viewers = access
            .viewers
            .iter()
            .map(|viewer| {
                let verifier = verifiers.next().ok_or("viewer credential unavailable")?;
                Ok((
                    crate::access::Principal {
                        id: format!("viewer:{}", viewer.id),
                        label: viewer.label.clone(),
                        role: crate::engine::Role::Viewer,
                        agent: viewer.agent.clone(),
                    },
                    verifier,
                ))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let proxy = verifiers.next();
        Ok(Self {
            operator,
            worker,
            viewers,
            proxy,
            feed,
            access,
        })
    }

    pub(crate) fn authenticate(
        &self,
        authorization: Option<&str>,
    ) -> Option<crate::access::Principal> {
        let candidate = authorization?.strip_prefix("Bearer ")?;
        if !token(candidate) {
            return None;
        }
        let is_operator = self.operator.matches(candidate.as_bytes());
        let is_worker = self.worker.matches(candidate.as_bytes());
        if is_operator {
            Some(crate::access::Principal {
                id: "local:operator".into(),
                label: "Local operator".into(),
                role: crate::engine::Role::Operator,
                agent: None,
            })
        } else if is_worker {
            Some(crate::access::Principal {
                id: "local:worker".into(),
                label: "Registered worker".into(),
                role: crate::engine::Role::Worker,
                agent: None,
            })
        } else {
            self.viewers
                .iter()
                .find(|(_, verifier)| verifier.matches(candidate.as_bytes()))
                .map(|(principal, _)| principal.clone())
        }
    }

    pub(crate) fn feed_matches(&self, candidate: &[u8]) -> bool {
        self.feed
            .as_ref()
            .is_some_and(|feed| feed.matches(candidate))
    }

    pub(crate) fn authenticate_request(
        &self,
        authorization: Option<&str>,
        proxy_key: Option<&str>,
        principal: Option<&str>,
    ) -> Option<crate::access::Principal> {
        if proxy_key.is_some() || principal.is_some() {
            // Never combine two identities or let a bearer override forged proxy headers.
            if authorization.is_some() || !self.proxy_matches(proxy_key?) {
                return None;
            }
            self.access.forwarded(principal?)
        } else {
            self.authenticate(authorization)
        }
    }

    pub(crate) fn proxy_matches(&self, candidate: &str) -> bool {
        token(candidate)
            && self
                .proxy
                .as_ref()
                .is_some_and(|verifier| verifier.matches(candidate.as_bytes()))
    }
}

fn token(candidate: &str) -> bool {
    candidate.len() == 64 && candidate.bytes().all(|byte| byte.is_ascii_hexdigit())
}
