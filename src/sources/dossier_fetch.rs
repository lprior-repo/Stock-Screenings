//! Live SEC document access for evidence dossiers.
//!
//! Wraps the shared live transport so dossier fetches inherit the SEC user agent,
//! request pacing, rate-limit cooldown and bounded reads used everywhere else.
use crate::error::{Error, Result};
use crate::model::Dataset;
use crate::policy::Policy;

use super::transport::{Delivery, Provider, Request, Retry, Service};
use std::time::Duration;

pub struct SecDocumentFetcher {
    provider: Provider,
    archive_attempts: Option<u32>,
}

impl SecDocumentFetcher {
    /// Live fetcher; requires `SEC_USER_AGENT` in the environment or key file.
    pub fn live(policy: &Policy) -> Self {
        Self {
            provider: Provider::live_free(policy),
            archive_attempts: None,
        }
    }

    /// Only the resumable archive waits for finite service cooldowns.
    pub fn archive(policy: &Policy) -> Self {
        Self {
            provider: Provider::live_free(policy),
            archive_attempts: Some(policy.data.max_attempts.clamp(1, 3)),
        }
    }

    /// Independent connection handle sharing SEC pacing and cooldown state.
    pub fn worker(&self) -> Result<Self> {
        Ok(Self {
            provider: self
                .provider
                .worker()
                .ok_or_else(|| Error::Invalid("live client required".into()))?,
            archive_attempts: self.archive_attempts,
        })
    }

    /// Raw `submissions/CIK##########.json` for a validated 10-digit CIK.
    pub fn submissions(&mut self, cik: &str) -> Result<Vec<u8>> {
        validate_cik(cik)?;
        self.get(Request {
            dataset: Dataset::SecSubmissions,
            subject: Some(format!("cik:{cik}")),
            service: Service::Sec,
            endpoint: format!("submissions/CIK{cik}.json"),
            query: Vec::new(),
        })
    }

    /// The complete EDGAR submission, including attached exhibits.
    pub fn complete_submission(&mut self, cik: &str, accession: &str) -> Result<Vec<u8>> {
        self.get(super::sec::complete_request(cik, accession)?)
    }

    /// Raw primary filing document from the EDGAR archive.
    pub fn document(
        &mut self,
        cik: &str,
        accession: &str,
        primary_document: &str,
        quarterly: bool,
    ) -> Result<Vec<u8>> {
        validate_cik(cik)?;
        let digits = cik.trim_start_matches('0');
        let accession_path = accession.replace('-', "");
        if accession_path.len() != 18
            || !accession_path.bytes().all(|byte| byte.is_ascii_digit())
            || primary_document.is_empty()
            || !primary_document
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Err(Error::Invalid(
                "invalid SEC archive document reference".into(),
            ));
        }
        self.get(Request {
            dataset: if quarterly {
                Dataset::QuarterlyReport
            } else {
                Dataset::AnnualReport
            },
            subject: Some(format!("cik:{cik}")),
            service: Service::Sec,
            endpoint: format!("Archives/edgar/data/{digits}/{accession_path}/{primary_document}"),
            query: Vec::new(),
        })
    }

    fn get(&mut self, request: Request) -> Result<Vec<u8>> {
        let attempts = self.archive_attempts;
        receive(
            &request.endpoint,
            attempts,
            || {
                let response = self.provider.fetch(&request)?;
                let delay = self.provider.sec_delay()?;
                Ok((response, delay))
            },
            std::thread::sleep,
        )
    }
}

fn receive(
    endpoint: &str,
    attempts: Option<u32>,
    mut fetch: impl FnMut() -> Result<(Delivery, Option<Duration>)>,
    mut sleep: impl FnMut(Duration),
) -> Result<Vec<u8>> {
    let mut transient = 1u32;
    loop {
        let (response, delay) = fetch()?;
        match response {
            Delivery::Cached(received) | Delivery::Received { body: received, .. } => {
                return Ok(received.bytes);
            }
            Delivery::Throttled { .. }
            | Delivery::Failed {
                code: "rate_limited" | "sec_retry_after",
                ..
            } if attempts.is_some() => {
                let wait = delay.ok_or_else(|| {
                    Error::SecAccess("indefinite SEC cooldown; job left pending".into())
                })?;
                // An expired cooldown can race with delivery of the response.
                let wait = wait.max(Duration::from_secs(1));
                eprintln!(
                    "SEC cooldown on {endpoint}, waiting {wait:?} before retrying the same request"
                );
                sleep(wait);
            }
            Delivery::NotConfigured { detail } | Delivery::Throttled { detail } => {
                if attempts.is_some() {
                    return Err(Error::SecAccess(detail));
                }
                return Err(Error::Source(format!(
                    "SEC fetch {endpoint} unavailable: {detail}"
                )));
            }
            Delivery::Failed {
                code: "entitlement_or_auth",
                detail,
                ..
            } if attempts.is_some() => return Err(Error::SecAccess(detail)),
            Delivery::Failed {
                retry: Retry::Allowed,
                code,
                ..
            } if attempts.is_some_and(|n| transient < n) => {
                let wait = Duration::from_secs(u64::from(transient));
                eprintln!("SEC {code} on {endpoint}, retrying after {wait:?}");
                sleep(wait);
                transient = transient.saturating_add(1);
            }
            Delivery::Failed { code, detail, .. } => {
                return Err(Error::Source(format!(
                    "SEC fetch {endpoint} failed ({code}): {detail}"
                )));
            }
        }
    }
}

fn validate_cik(cik: &str) -> Result<()> {
    if cik.len() == 10 && cik.bytes().all(|byte| byte.is_ascii_digit()) {
        Ok(())
    } else {
        Err(Error::Invalid("SEC fetch requires a 10-digit CIK".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::transport::Received;

    fn failure(code: &'static str, retry: Retry) -> Delivery {
        Delivery::Failed {
            body: None,
            code,
            detail: "discarded".into(),
            retry,
        }
    }

    #[test]
    fn archive_resumes_after_repeated_rate_limits_and_shared_holds() {
        let mut responses = [
            (failure("rate_limited", Retry::Stop), 60),
            (
                Delivery::Throttled {
                    detail: "shared hold".into(),
                },
                1800,
            ),
            (failure("sec_retry_after", Retry::Allowed), 15),
            (failure("rate_limited", Retry::Stop), 0),
            (
                Delivery::Received {
                    status: 200,
                    body: Received {
                        bytes: b"annual report".to_vec(),
                        retrieved_at: "2026-01-01T00:00:00Z".into(),
                    },
                },
                0,
            ),
        ]
        .into_iter();
        let mut sleeps = Vec::new();
        let bytes = receive(
            "primary.htm",
            Some(1),
            || {
                let (delivery, seconds) = responses
                    .next()
                    .ok_or_else(|| Error::Invalid("unexpected retry".into()))?;
                Ok((delivery, Some(Duration::from_secs(seconds))))
            },
            |d| sleeps.push(d.as_secs()),
        );
        assert!(matches!(bytes, Ok(body) if body == b"annual report"));
        assert_eq!(sleeps, [60, 1800, 15, 1]);
    }

    #[test]
    fn missing_document_does_not_wait_or_retry_and_transient_errors_are_bounded() {
        for (code, retry, expected) in [
            ("sec_not_found", Retry::Stop, vec![]),
            ("fetch_error", Retry::Allowed, vec![1, 2]),
        ] {
            let mut sleeps = Vec::new();
            let result = receive(
                "primary.htm",
                Some(3),
                || Ok((failure(code, retry), Some(Duration::ZERO))),
                |d| sleeps.push(d.as_secs()),
            );
            assert!(matches!(result,Err(Error::Source(msg)) if msg.contains(code)));
            assert_eq!(sleeps, expected);
        }
    }

    #[test]
    fn access_block_and_unrepresentable_holds_do_not_fail_individual_jobs() {
        for code in ["rate_limited", "entitlement_or_auth"] {
            let result = receive(
                "primary.htm",
                Some(3),
                || Ok((failure(code, Retry::Stop), None)),
                drop,
            );
            assert!(matches!(result, Err(Error::SecAccess(_))));
        }
        let result = receive(
            "primary.htm",
            Some(3),
            || {
                Ok((
                    Delivery::NotConfigured {
                        detail: "missing contact".into(),
                    },
                    None,
                ))
            },
            drop,
        );
        assert!(matches!(result, Err(Error::SecAccess(_))));
        let dossier = receive(
            "primary.htm",
            None,
            || {
                Ok((
                    failure("rate_limited", Retry::Stop),
                    Some(Duration::from_secs(60)),
                ))
            },
            drop,
        );
        assert!(matches!(dossier, Err(Error::Source(_))));
    }
}
