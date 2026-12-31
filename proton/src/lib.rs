pub mod drive;

use glib::KeyFile;
use std::collections::HashMap;
use url::Url;

pub const SERVICES: [(&str, &str); 4] = [
    ("mail-disabled", "MailEnabled"),
    ("calendar-disabled", "CalendarEnabled"),
    ("contacts-disabled", "ContactsEnabled"),
    ("files-disabled", "FilesEnabled"),
];

pub type Result<T> = std::result::Result<T, &'static str>;

#[derive(Debug, Clone)]
pub struct Mail {
    pub imap: u16,
    pub smtp: u16,
    pub implicit_tls: bool,
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub email: String,
    pub mail: Option<Mail>,
    pub calendar: Option<Url>,
    pub contacts: Option<Url>,
    pub dav_users: [String; 2],
    pub drive_id: Option<String>,
    pub enabled: [bool; 4],
}

pub fn address(input: &str) -> Result<String> {
    let input = input.trim();
    if input.len() > 254
        || !input
            .split_once('@')
            .is_some_and(|(user, host)| !user.is_empty() && !host.is_empty() && !host.contains('@'))
        || input
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "/\\?#:".contains(c))
    {
        return Err("Informe o endereço de e-mail da conta Proton.");
    }
    Ok(input.to_ascii_lowercase())
}

pub fn port(text: &str) -> Result<u16> {
    text.trim()
        .parse::<u16>()
        .ok()
        .filter(|p| *p >= 1024)
        .ok_or("Use portas locais entre 1024 e 65535.")
}

pub fn username(input: &str) -> Result<String> {
    let text = input.trim();
    if text.len() > 254 || text.chars().any(char::is_control) || text.contains(':') {
        return Err("Informe apenas o nome de usuário da ponte, sem senha.");
    }
    Ok(text.to_owned())
}

pub fn collection(input: &str) -> Result<Url> {
    const ERROR: &str = "Use a URL da coleção local com http://127.0.0.1:porta/caminho/ ou HTTPS, sem senha, parâmetros ou fragmento.";
    let mut url = Url::parse(input.trim()).map_err(|_| ERROR)?;
    if !matches!(url.scheme(), "http" | "https")
        || !matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port().unwrap_or_default() < 1024
        || input.chars().any(char::is_control)
        || url.path() == "/"
    {
        return Err(ERROR);
    }
    if !url.path().ends_with('/') {
        url.path_segments_mut().map_err(|_| ERROR)?.push("");
    }
    Ok(url)
}

impl Profile {
    pub fn read(file: &KeyFile, group: &str) -> Self {
        let get = |k: &str| {
            file.string(group, k)
                .ok()
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty())
        };
        let legacy = !file.has_key(group, "ProtonEmail").unwrap_or(false);
        let email = get("ProtonEmail")
            .or_else(|| get("PresentationIdentity"))
            .and_then(|s| address(&s).ok())
            .unwrap_or_default();
        let mail = match (
            get("ImapPort").and_then(|s| port(&s).ok()),
            get("SmtpPort").and_then(|s| port(&s).ok()),
        ) {
            (Some(imap), Some(smtp)) if !email.is_empty() && imap != smtp => Some(Mail {
                imap,
                smtp,
                implicit_tls: file.boolean(group, "ImplicitTls").unwrap_or(false),
            }),
            _ => None,
        };
        let dav = |k: &str| {
            get(k)
                .and_then(|s| collection(&s).ok())
                .filter(|_| !email.is_empty())
        };
        let drive_id = if legacy {
            get("Identity")
        } else {
            get("ProtonDriveId")
        };
        let dav_users = ["CalDavUser", "CardDavUser"]
            .map(|k| get(k).and_then(|s| username(&s).ok()).unwrap_or_default());
        let mut profile = Self {
            email: email.clone(),
            mail,
            calendar: dav("CalDavUri"),
            contacts: dav("CardDavUri"),
            dav_users,
            drive_id,
            enabled: [false; 4],
        };
        for (i, (_, key)) in SERVICES.iter().enumerate() {
            profile.enabled[i] =
                profile.configured(i) && file.boolean(group, key).unwrap_or(legacy && i == 3);
        }
        profile
    }

    pub fn configured(&self, i: usize) -> bool {
        match i {
            0 => self.mail.is_some(),
            1 => self.calendar.is_some(),
            2 => self.contacts.is_some(),
            3 => self.drive_id.is_some(),
            _ => false,
        }
    }

    pub fn details(&self) -> HashMap<String, String> {
        let mut values = HashMap::from([
            ("ProtonEmail".to_owned(), self.email.clone()),
            (
                "ProtonDriveId".to_owned(),
                self.drive_id.clone().unwrap_or_default(),
            ),
            (
                "ImapPort".to_owned(),
                self.mail
                    .as_ref()
                    .map(|m| m.imap.to_string())
                    .unwrap_or_default(),
            ),
            (
                "SmtpPort".to_owned(),
                self.mail
                    .as_ref()
                    .map(|m| m.smtp.to_string())
                    .unwrap_or_default(),
            ),
            (
                "ImplicitTls".to_owned(),
                self.mail
                    .as_ref()
                    .is_some_and(|m| m.implicit_tls)
                    .to_string(),
            ),
            (
                "CalDavUri".to_owned(),
                self.calendar
                    .as_ref()
                    .map(Url::to_string)
                    .unwrap_or_default(),
            ),
            (
                "CardDavUri".to_owned(),
                self.contacts
                    .as_ref()
                    .map(Url::to_string)
                    .unwrap_or_default(),
            ),
            ("CalDavUser".to_owned(), self.dav_users[0].clone()),
            ("CardDavUser".to_owned(), self.dav_users[1].clone()),
        ]);
        for (i, (_, key)) in SERVICES.iter().enumerate() {
            values.insert(
                key.to_string(),
                (self.enabled[i] && self.configured(i)).to_string(),
            );
        }
        values
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_collections_exclude_secrets_and_foreign_hosts() {
        for uri in [
            "https://mail.example:1234/book/",
            "http://127.0.0.1:22/book/",
            "http://user:pw@localhost:8000/book/",
            "http://localhost:8080/book?token=x",
            "ftp://localhost:9080/book",
            "http://localhost:8080/",
            "http://127.0.0.1:8080/book#secret",
        ] {
            assert!(collection(uri).is_err(), "{uri}");
        }
        assert_eq!(
            collection("http://127.0.0.1:8080/book").unwrap().path(),
            "/book/"
        );
    }

    #[test]
    fn previous_drive_link_does_not_enable_other_services() {
        let key = KeyFile::new();
        key.set_string("a", "Identity", "previous-id");
        let p = Profile::read(&key, "a");
        assert_eq!(p.drive_id.as_deref(), Some("previous-id"));
        assert_eq!(p.enabled, [false, false, false, true]);
        key.set_boolean("a", "FilesEnabled", false);
        assert!(!Profile::read(&key, "a").enabled[3]);
    }

    #[test]
    fn malformed_account_cannot_advertise_services() {
        let key = KeyFile::new();
        key.set_string("a", "ProtonEmail", "me@example.invalid");
        key.set_string("a", "CalDavUri", "https://elsewhere.invalid:8443/calendar/");
        for (_, name) in SERVICES {
            key.set_boolean("a", name, true);
        }
        assert_eq!(Profile::read(&key, "a").enabled, [false; 4]);
    }
}
