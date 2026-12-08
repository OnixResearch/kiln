use hmac::Mac as _;

pub(crate) mod capability;

#[cfg(test)]
mod tests;

type HmacSha256 = hmac::Hmac<sha2::Sha256>;

pub(crate) const WORKER_AUTHORITY_KEY_CONTEXT: &str =
    "kiln.web.worker-capability-authority.ed25519.v1";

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

#[derive(Clone, Debug)]
pub(crate) enum HttpAuthDecision {
    Admitted(crate::access::Principal),
    Unauthenticated,
    Forbidden {
        status: u16,
        principal: Option<crate::access::Principal>,
        code: &'static str,
    },
}

impl HttpAuthDecision {
    pub(crate) fn audit_principal(&self) -> Option<&crate::access::Principal> {
        match self {
            Self::Admitted(principal) => Some(principal),
            Self::Forbidden { principal, .. } => principal.as_ref(),
            Self::Unauthenticated => None,
        }
    }
}

// r[impl kiln.web.authentication]
// r[impl kiln.aspen_molten.capability_auth]
pub(crate) struct Credentials {
    operator: TokenVerifier,
    legacy_worker_seed: TokenVerifier,
    worker_authority: capability::WorkerCapabilityAuthority,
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
        let worker_authority_seed =
            zeroize::Zeroizing::new(blake3::derive_key(WORKER_AUTHORITY_KEY_CONTEXT, &worker));
        let worker_authority = capability::WorkerCapabilityAuthority::from_seed(
            *worker_authority_seed,
            &profile.origin,
        )?;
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
        Self::assemble(profile, access, verifiers, worker_authority)
    }

    fn assemble(
        profile: &crate::profile::ServiceProfile,
        access: crate::access::AccessProfile,
        verifiers: Vec<TokenVerifier>,
        worker_authority: capability::WorkerCapabilityAuthority,
    ) -> Result<Self, String> {
        let mut verifiers = verifiers.into_iter();
        let operator = verifiers.next().ok_or("operator credential unavailable")?;
        let legacy_worker_seed = verifiers.next().ok_or("worker credential unavailable")?;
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
            legacy_worker_seed,
            worker_authority,
            viewers,
            proxy,
            feed,
            access,
        })
    }

    // r[impl kiln.aspen_molten.capability_auth]
    pub(crate) fn authenticate(
        &self,
        authorization: Option<&str>,
    ) -> Option<crate::access::Principal> {
        self.authenticate_at(authorization, crate::host::wall_ms())
    }

    // r[impl kiln.aspen_molten.capability_auth]
    pub(crate) fn authenticate_at(
        &self,
        authorization: Option<&str>,
        now_ms: u64,
    ) -> Option<crate::access::Principal> {
        let candidate = authorization?.strip_prefix("Bearer ")?;
        if candidate.starts_with(capability::WORKER_UCAN_PREFIX) {
            return self
                .worker_authority
                .verify_liveness(candidate, now_ms)
                .ok()
                .map(|grant| grant.principal);
        }
        if !token(candidate) {
            return None;
        }
        let is_operator = self.operator.matches(candidate.as_bytes());
        let is_legacy_worker = self.legacy_worker_seed.matches(candidate.as_bytes());
        if is_operator {
            Some(crate::access::Principal {
                id: "local:operator".into(),
                label: "Local operator".into(),
                role: crate::engine::Role::Operator,
                agent: None,
            })
        } else if is_legacy_worker {
            // Static shared worker secrets are never admitted as worker principals.
            None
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

    // r[impl kiln.aspen_molten.capability_auth]
    pub(crate) fn authenticate_http_target(
        &self,
        authorization: Option<&str>,
        proxy_key: Option<&str>,
        principal: Option<&str>,
        method: &str,
        target: &str,
        now_ms: u64,
    ) -> HttpAuthDecision {
        if proxy_key.is_some() || principal.is_some() {
            return match self.authenticate_request(authorization, proxy_key, principal) {
                Some(admitted) => HttpAuthDecision::Admitted(admitted),
                None => HttpAuthDecision::Unauthenticated,
            };
        }
        let Some(candidate) = authorization.and_then(|value| value.strip_prefix("Bearer ")) else {
            return HttpAuthDecision::Unauthenticated;
        };
        let path = target
            .split_once('?')
            .map_or(target, |(prefix, _)| prefix);
        if candidate.starts_with(capability::WORKER_UCAN_PREFIX) {
            return self.authenticate_worker_ucan_http(candidate, method, target, path, now_ms);
        }
        if !token(candidate) {
            return HttpAuthDecision::Unauthenticated;
        }
        if self.operator.matches(candidate.as_bytes()) {
            return HttpAuthDecision::Admitted(crate::access::Principal {
                id: "local:operator".into(),
                label: "Local operator".into(),
                role: crate::engine::Role::Operator,
                agent: None,
            });
        }
        if self.legacy_worker_seed.matches(candidate.as_bytes()) {
            // Reject static shared 64-hex worker secrets fail-closed on every route:
            // worker action routes fail with 401 unauthorized; non-worker `/api/` routes
            // fail with 403 scope denial without ever admitting a worker principal.
            if path.starts_with("/api/")
                && !path.starts_with("/api/triggers/")
                && capability::WorkerRouteScope::from_http(method, target).is_none()
            {
                let (status, code) = non_worker_route_denial(path);
                return HttpAuthDecision::Forbidden {
                    status,
                    principal: None,
                    code,
                };
            }
            return HttpAuthDecision::Unauthenticated;
        }
        match self
            .viewers
            .iter()
            .find(|(_, verifier)| verifier.matches(candidate.as_bytes()))
            .map(|(viewer, _)| viewer.clone())
        {
            Some(viewer) => HttpAuthDecision::Admitted(viewer),
            None => HttpAuthDecision::Unauthenticated,
        }
    }

    fn authenticate_worker_ucan_http(
        &self,
        candidate: &str,
        method: &str,
        target: &str,
        path: &str,
        now_ms: u64,
    ) -> HttpAuthDecision {
        let Some(required_scope) = capability::WorkerRouteScope::from_http(method, target) else {
            return match self.worker_authority.verify_liveness(candidate, now_ms) {
                Ok(grant) => {
                    let (status, code) = non_worker_route_denial(path);
                    HttpAuthDecision::Forbidden {
                        status,
                        principal: Some(grant.principal),
                        code,
                    }
                }
                Err(_) => HttpAuthDecision::Unauthenticated,
            };
        };
        match self
            .worker_authority
            .verify_for_scope(candidate, &required_scope, now_ms)
        {
            Ok(grant) => HttpAuthDecision::Admitted(grant.principal),
            Err(capability::CapabilityAuthError::ScopeDenied) => {
                let audit_principal = self
                    .worker_authority
                    .verify_liveness(candidate, now_ms)
                    .ok()
                    .map(|grant| grant.principal);
                HttpAuthDecision::Forbidden {
                    status: 403,
                    principal: audit_principal,
                    code: "capability_scope_denied",
                }
            }
            Err(_) => HttpAuthDecision::Unauthenticated,
        }
    }

    #[cfg(test)]
    pub(crate) fn authenticate_worker_capability(
        &self,
        authorization: Option<&str>,
        scope: &capability::WorkerRouteScope,
        now_ms: u64,
    ) -> Result<capability::VerifiedWorkerGrant, capability::CapabilityAuthError> {
        let candidate = authorization
            .and_then(|value| value.strip_prefix("Bearer "))
            .ok_or(capability::CapabilityAuthError::Malformed)?;
        if token(candidate) && self.legacy_worker_seed.matches(candidate.as_bytes()) {
            return Err(capability::CapabilityAuthError::StaticWorkerSecretRejected);
        }
        self.worker_authority
            .verify_for_scope(candidate, scope, now_ms)
    }

    #[cfg(test)]
    pub(crate) fn worker_authority(&self) -> &capability::WorkerCapabilityAuthority {
        &self.worker_authority
    }

    pub(crate) fn proxy_matches(&self, candidate: &str) -> bool {
        token(candidate)
            && self
                .proxy
                .as_ref()
                .is_some_and(|verifier| verifier.matches(candidate.as_bytes()))
    }
}

fn non_worker_route_denial(path: &str) -> (u16, &'static str) {
    if path.starts_with(crate::badges::CANONICAL_BADGE_PREFIX) {
        (404, "not_found")
    } else if path == "/api/events" {
        (403, "events_forbidden")
    } else {
        (403, "worker_scope")
    }
}

fn token(candidate: &str) -> bool {
    candidate.len() == 64 && candidate.bytes().all(|byte| byte.is_ascii_hexdigit())
}
