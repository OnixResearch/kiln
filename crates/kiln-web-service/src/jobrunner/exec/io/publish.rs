//! Filesystem/network shell for declared report ingress; no report outcome affects child exit truth.

use base64::Engine;

struct EncodedReport {
    body_base64: Option<String>,
    blake3: Option<crate::reports::Blake3Hex>,
    unavailable: Option<String>,
    has_bytes: bool,
}

fn encode_declared(
    checkout: &std::path::Path,
    path: &std::path::Path,
    total_report_bytes: &mut usize,
) -> Result<EncodedReport, String> {
    match read_declared(checkout, path) {
        Ok(bytes) => {
            *total_report_bytes = total_report_bytes
                .checked_add(bytes.len())
                .ok_or("worker report total overflow")?;
            if *total_report_bytes > crate::reports::MAX_TOTAL_REPORT_BYTES {
                return Err("worker report total exceeds bound".into());
            }
            Ok(EncodedReport {
                body_base64: Some(base64::engine::general_purpose::STANDARD.encode(&bytes)),
                blake3: Some(crate::reports::Blake3Hex::of_bytes(&bytes)),
                unavailable: None,
                has_bytes: true,
            })
        }
        // This also covers absent files. The safe descriptor walker deliberately
        // does not reveal filesystem details or follow links to classify failures.
        Err(_) => Ok(EncodedReport {
            body_base64: None,
            blake3: None,
            unavailable: Some("unreadable".into()),
            has_bytes: false,
        }),
    }
}

impl crate::jobrunner::rpc::ServiceClient {
    /// Called after every completed command, including failures and cancellation.
    /// Attempt all declarations even if one is missing or rejected. Unavailability
    /// is recorded explicitly and returns ingress failure, never a passing suite.
    pub(crate) fn upload_reports(
        &self,
        batch: &super::ReportBatch<'_>,
        total_report_bytes: &mut usize,
    ) -> Result<(), String> {
        let mut first_error = None;
        for declaration in &batch.step.reports {
            let result = self.upload_one_report(batch, declaration, total_report_bytes);
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn upload_one_report(
        &self,
        batch: &super::ReportBatch<'_>,
        declaration: &crate::reports::ReportDeclaration,
        total_report_bytes: &mut usize,
    ) -> Result<(), String> {
        let current = self
            .lookup(batch.profile, batch.source)?
            .ok_or("worker active report run missing")?;
        crate::jobrunner::rpc::http::exact_binding(batch.binding, &current)?;
        if !current
            .nodes
            .iter()
            .any(|node| node.id == batch.step.node_id)
        {
            return Err("worker report node binding invalid".into());
        }
        let encoded = encode_declared(batch.checkout, &declaration.path, total_report_bytes)?;
        let name = declaration
            .path
            .to_str()
            .ok_or("worker report name invalid")?
            .to_owned();
        let request = crate::reports::ReportUpload {
            binding: crate::reports::ReportBinding {
                run_id: batch.binding.id.clone(),
                source_revision: batch.binding.source_revision.clone(),
                attempt_id: batch.binding.attempt_id.clone(),
                execution: batch.binding.execution.clone(),
                node_id: batch.step.node_id.clone(),
            },
            kind: declaration.kind,
            name,
            body_base64: encoded.body_base64,
            blake3: encoded.blake3,
            unavailable: encoded.unavailable,
        };
        let authorization = self.authorization_for(
            &format!("run:{}", batch.binding.id),
            crate::auth::capability::WorkerAbility::ReportUpload,
        )?;
        let response = self
            .client
            .post(format!(
                "{}/api/runs/{}/reports",
                self.origin, batch.binding.id
            ))
            .header(reqwest::header::AUTHORIZATION, authorization)
            .header(reqwest::header::ORIGIN, &self.origin)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&request).map_err(|_| "worker report encoding failed")?)
            .send()
            .map_err(|_| "worker report upload failed")?;
        self.response(response)?;
        if encoded.has_bytes {
            Ok(())
        } else {
            Err("declared worker report missing or unreadable".into())
        }
    }
}

fn read_declared(
    checkout: &std::path::Path,
    relative: &std::path::Path,
) -> Result<Vec<u8>, String> {
    if !crate::reports::safe_relative_path(relative) {
        return Err("worker report path invalid".into());
    }
    crate::worker::files::artifact(checkout, relative, crate::reports::MAX_REPORT_BYTES)
}

#[cfg(test)]
mod tests {
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn declared_reports_read_exact_regular_bytes_and_deny_missing_links_escapes_and_oversize()
    -> TestResult {
        let root = tempfile::tempdir()?;
        let source = b"<testsuite tests='1'><testcase name='real'/></testsuite>";
        std::fs::write(root.path().join("real.xml"), source)?;
        assert_eq!(
            super::read_declared(root.path(), std::path::Path::new("real.xml"))?,
            source
        );
        assert!(super::read_declared(root.path(), std::path::Path::new("missing.xml")).is_err());
        assert!(super::read_declared(root.path(), std::path::Path::new("../real.xml")).is_err());
        std::os::unix::fs::symlink("real.xml", root.path().join("link.xml"))?;
        assert!(super::read_declared(root.path(), std::path::Path::new("link.xml")).is_err());
        std::os::unix::fs::symlink(root.path(), root.path().join("directory-link"))?;
        assert!(
            super::read_declared(root.path(), std::path::Path::new("directory-link/real.xml"))
                .is_err()
        );
        std::fs::write(
            root.path().join("large.xml"),
            vec![b'x'; crate::reports::MAX_REPORT_BYTES + 1],
        )?;
        assert!(super::read_declared(root.path(), std::path::Path::new("large.xml")).is_err());
        std::fs::hard_link(root.path().join("real.xml"), root.path().join("hard.xml"))?;
        assert!(super::read_declared(root.path(), std::path::Path::new("hard.xml")).is_err());
        Ok(())
    }
}
