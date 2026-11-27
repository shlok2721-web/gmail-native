//! `users.settings.sendAs`: the addresses the account may send from, and their signatures.
//! Covered by the `gmail.modify` scope the app already holds.

use super::bodies::signature_to_text;
use super::client::GmailClient;
use super::models::{SendAsList, SendAsResource};
use crate::errors::Result;
use crate::models::account::SendAs;

impl GmailClient {
    pub async fn list_send_as(&self) -> Result<Vec<SendAs>> {
        let list: SendAsList = self
            .get(
                "/users/me/settings/sendAs",
                &[(
                    "fields",
                    "sendAs(sendAsEmail,displayName,signature,isDefault,isPrimary,verificationStatus)",
                )],
            )
            .await?;
        Ok(identities_from(list.send_as))
    }
}

/// Verified identities only, the default first, exactly one marked default.
pub fn identities_from(resources: Vec<SendAsResource>) -> Vec<SendAs> {
    let mut identities: Vec<(bool, SendAs)> = resources
        .into_iter()
        .filter(|r| {
            r.verification_status
                .as_deref()
                .map_or(true, |s| s == "accepted")
        })
        .map(|r| {
            (
                r.is_primary,
                SendAs {
                    email: r.send_as_email,
                    display_name: r
                        .display_name
                        .map(|n| n.trim().to_owned())
                        .filter(|n| !n.is_empty()),
                    signature: r.signature.as_deref().and_then(signature_to_text),
                    is_default: r.is_default,
                },
            )
        })
        .collect();

    if !identities.iter().any(|(_, i)| i.is_default) {
        // Fall back to the primary address, else the first one.
        let index = identities
            .iter()
            .position(|(primary, _)| *primary)
            .unwrap_or(0);
        if let Some((_, identity)) = identities.get_mut(index) {
            identity.is_default = true;
        }
    }
    let mut seen_default = false;
    for (_, identity) in &mut identities {
        if identity.is_default {
            if seen_default {
                identity.is_default = false;
            }
            seen_default = true;
        }
    }
    identities.sort_by_key(|(_, identity)| !identity.is_default);
    identities
        .into_iter()
        .map(|(_, identity)| identity)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: &str) -> Vec<SendAs> {
        identities_from(serde_json::from_str::<SendAsList>(json).unwrap().send_as)
    }

    #[test]
    fn keeps_verified_identities_default_first_with_text_signatures() {
        let list = parse(
            r#"{"sendAs":[
              {"sendAsEmail":"alias@example.com","displayName":"Alias","isDefault":false,"verificationStatus":"accepted"},
              {"sendAsEmail":"me@example.com","displayName":"Me","isPrimary":true,"isDefault":true,
               "signature":"<div>Me<br>Acme</div>"},
              {"sendAsEmail":"pending@example.com","verificationStatus":"pending"}]}"#,
        );
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].email, "me@example.com");
        assert!(list[0].is_default && !list[1].is_default);
        assert_eq!(list[0].signature.as_deref(), Some("Me\nAcme"));
        assert_eq!(list[1].signature, None);
    }

    #[test]
    fn always_has_exactly_one_default() {
        let list = parse(
            r#"{"sendAs":[{"sendAsEmail":"a@example.com"},{"sendAsEmail":"b@example.com","isPrimary":true}]}"#,
        );
        assert_eq!(list.iter().filter(|i| i.is_default).count(), 1);
        assert_eq!(list[0].email, "b@example.com");

        let two = parse(
            r#"{"sendAs":[{"sendAsEmail":"a@example.com","isDefault":true},{"sendAsEmail":"b@example.com","isDefault":true}]}"#,
        );
        assert_eq!(two.iter().filter(|i| i.is_default).count(), 1);
        assert!(parse(r#"{"sendAs":[]}"#).is_empty());
    }
}
