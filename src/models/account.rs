//! The connected Google account (identity only; tokens are never stored here) and the
//! addresses it may send from.

use super::message::Address;

#[derive(Debug, Clone)]
pub struct Account {
    pub email_address: String,
    pub display_name: String,
}

impl Account {
    /// `users.getProfile` only returns the address, so the display name is derived:
    /// `john.doe@example.com` -> "John Doe".
    pub fn from_email(email: &str) -> Self {
        let local = email.split('@').next().unwrap_or(email);
        let display_name = local
            .split(['.', '_', '-'])
            .filter(|part| !part.is_empty())
            .map(capitalise)
            .collect::<Vec<_>>()
            .join(" ");
        Self {
            email_address: email.to_owned(),
            display_name: if display_name.is_empty() {
                email.to_owned()
            } else {
                display_name
            },
        }
    }
}

/// One entry of the account switcher: an account that has signed in on this computer.
#[derive(Debug, Clone)]
pub struct AccountEntry {
    pub email: String,
    pub display_name: String,
    /// The stored 64x64 PNG thumbnail (see `db::profiles`), if there is one.
    pub avatar_png: Option<Vec<u8>>,
}

impl AccountEntry {
    pub fn new(email: &str, avatar_png: Option<Vec<u8>>) -> Self {
        Self {
            email: email.to_owned(),
            display_name: Account::from_email(email).display_name,
            avatar_png,
        }
    }
}

/// One "send mail as" identity of the account (`users.settings.sendAs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendAs {
    pub email: String,
    pub display_name: Option<String>,
    /// The signature converted to plain text (Gmail stores it as HTML).
    pub signature: Option<String>,
    pub is_default: bool,
}

impl SendAs {
    pub fn address(&self) -> Address {
        Address {
            name: self.display_name.clone().filter(|n| !n.trim().is_empty()),
            email: self.email.clone(),
        }
    }

    /// Used until the real list has loaded, or when Gmail refuses to list identities.
    pub fn fallback(account: &Account) -> Self {
        Self {
            email: account.email_address.clone(),
            display_name: None,
            signature: None,
            is_default: true,
        }
    }

    /// Entry of the "From" drop-down.
    pub fn label(&self) -> String {
        super::draft::format_address(&self.address())
    }
}

/// Every address that counts as "me" (primary plus aliases), lowercase-insensitive.
pub fn own_addresses(account: &Account, identities: &[SendAs]) -> Vec<String> {
    let mut all = vec![account.email_address.clone()];
    for identity in identities {
        if !all.iter().any(|a| a.eq_ignore_ascii_case(&identity.email)) {
            all.push(identity.email.clone());
        }
    }
    all
}

fn capitalise(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_name_is_derived_from_the_address() {
        assert_eq!(
            Account::from_email("john.doe@gmail.com").display_name,
            "John Doe"
        );
        assert_eq!(Account::from_email("alice@gmail.com").display_name, "Alice");
        assert_eq!(Account::from_email("@x.com").display_name, "@x.com");
    }
}
