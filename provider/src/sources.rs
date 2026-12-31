use geoa_proton::{Profile, Result};
use glib::{KeyFile, KeyFileFlags, Variant, prelude::*, variant::ObjectPath};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const BUS: &str = "org.gnome.evolution.dataserver.Sources5";
const ROOT: &str = "/org/gnome/evolution/dataserver/SourceManager";
const SOURCE: &str = "org.gnome.evolution.dataserver.Source";
const GROUP: &str = "Data Source";
const OFFLINE: &str = "Registro do Evolution indisponível.";
type Objects = HashMap<ObjectPath, HashMap<String, HashMap<String, Variant>>>;

fn source(id: &str, role: &str, label: &str) -> KeyFile {
    let file = KeyFile::new();
    file.set_string(GROUP, "DisplayName", label);
    file.set_string(GROUP, "Parent", "");
    file.set_boolean(GROUP, "Enabled", true);
    file.set_string("GEOA", "AccountId", id);
    file.set_string("GEOA", "Role", role);
    file
}

// A different bridge endpoint must never inherit a stored password or TLS
// exception belonging to the previous endpoint.
fn uid(id: &str, role: &str, email: &str, endpoint: &str) -> String {
    let digest = Sha256::digest(format!("{id}\0{role}\0{email}\0{endpoint}"));
    format!("geoa-proton-{role}-{digest:x}")
}

fn connection(file: &KeyFile, host: &str, port: u16, user: &str, auth: &str, security: &str) {
    file.set_string("Authentication", "Host", host);
    file.set_integer("Authentication", "Port", port.into());
    file.set_string("Authentication", "User", user);
    file.set_string("Authentication", "Method", auth);
    file.set_string("Security", "Method", security);
}

fn desired(id: &str, p: &Profile) -> HashMap<String, KeyFile> {
    let mut sources = HashMap::new();
    let label = format!("Proton · {}", p.email);
    if p.enabled[0]
        && let Some(mail) = &p.mail
    {
        let endpoint = format!("{}:{}:{}", mail.imap, mail.smtp, mail.implicit_tls);
        let uid_for = |role| uid(id, role, &p.email, &endpoint);
        let security = if mail.implicit_tls {
            "ssl-on-alternate-port"
        } else {
            "starttls-on-standard-port"
        };
        let identity = source(id, "identity", &label);
        identity.set_string("Mail Identity", "Address", &p.email);
        identity.set_string("Mail Identity", "Name", &p.email);
        identity.set_string("Mail Submission", "TransportUid", &uid_for("smtp"));
        sources.insert(uid_for("identity"), identity);
        let smtp = source(id, "smtp", &label);
        smtp.set_string("Mail Transport", "BackendName", "smtp");
        connection(&smtp, "127.0.0.1", mail.smtp, &p.email, "PLAIN", security);
        sources.insert(uid_for("smtp"), smtp);
        let imap = source(id, "imap", &label);
        imap.set_string("Mail Account", "BackendName", "imapx");
        imap.set_string("Mail Account", "IdentityUid", &uid_for("identity"));
        connection(&imap, "127.0.0.1", mail.imap, &p.email, "none", security);
        sources.insert(uid_for("imap"), imap);
    }
    for (index, endpoint, role, extension, backend) in [
        (1, &p.calendar, "calendar", "Calendar", "caldav"),
        (2, &p.contacts, "contacts", "Address Book", "carddav"),
    ] {
        if p.enabled[index]
            && let Some(url) = endpoint
        {
            let file = source(id, role, &label);
            file.set_string(extension, "BackendName", backend);
            file.set_string("WebDAV Backend", "ResourcePath", url.path());
            file.set_string("WebDAV Backend", "EmailAddress", &p.email);
            let security = if url.scheme() == "https" {
                "tls"
            } else {
                "none"
            };
            let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
            let user = &p.dav_users[index - 1];
            let user = if user.is_empty() { &p.email } else { user };
            connection(
                &file,
                host,
                url.port().unwrap_or_default(),
                user,
                "plain/password",
                security,
            );
            sources.insert(uid(id, role, user, url.as_str()), file);
        }
    }
    sources
}

pub fn reconcile(id: &str, profile: Option<&Profile>) -> Result<()> {
    if id.is_empty() {
        return Err("Conta sem identificador.");
    }
    let mut pending = profile.map(|p| desired(id, p)).unwrap_or_default();
    let bus =
        gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).map_err(|_| OFFLINE)?;
    let call = |path: &str, iface: &str, method: &str, params: Option<&Variant>| {
        bus.call_sync(
            Some(BUS),
            path,
            iface,
            method,
            params,
            None,
            gio::DBusCallFlags::NONE,
            10_000,
            gio::Cancellable::NONE,
        )
        .map_err(|_| OFFLINE)
    };
    let (objects,) = call(
        ROOT,
        "org.freedesktop.DBus.ObjectManager",
        "GetManagedObjects",
        None,
    )?
    .get::<(Objects,)>()
    .ok_or(OFFLINE)?;
    for (path, interfaces) in objects {
        let Some(props) = interfaces.get(SOURCE) else {
            continue;
        };
        let Some(uid) = props
            .get("UID")
            .and_then(Variant::str)
            .filter(|uid| uid.starts_with("geoa-proton-"))
        else {
            continue;
        };
        let file = KeyFile::new();
        let Some(data) = props.get("Data").and_then(Variant::str) else {
            continue;
        };
        file.load_from_data(
            data,
            KeyFileFlags::KEEP_COMMENTS | KeyFileFlags::KEEP_TRANSLATIONS,
        )
        .map_err(|_| OFFLINE)?;
        if file.string("GEOA", "AccountId").ok().as_deref() != Some(id) {
            continue;
        }
        let enabled = pending.remove(uid).is_some();
        // Keep the user's other source settings, offline data and saved secrets.
        if file.boolean(GROUP, "Enabled").unwrap_or(true) != enabled {
            file.set_boolean(GROUP, "Enabled", enabled);
            call(
                path.as_str(),
                "org.gnome.evolution.dataserver.Source.Writable",
                "Write",
                Some(&(file.to_data().as_str(),).to_variant()),
            )?;
        }
    }
    if !pending.is_empty() {
        let new: HashMap<String, String> = pending
            .into_iter()
            .map(|(uid, file)| (uid, file.to_data().to_string()))
            .collect();
        call(
            ROOT,
            "org.gnome.evolution.dataserver.SourceManager",
            "CreateSources",
            Some(&(new,).to_variant()),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn different_endpoints_and_accounts_get_distinct_credential_ids() {
        let original = uid(
            "account_1",
            "calendar",
            "one@example.invalid",
            "http://localhost:9000/a/",
        );
        assert_ne!(
            original,
            uid(
                "account_2",
                "calendar",
                "one@example.invalid",
                "http://localhost:9000/a/"
            )
        );
        assert_ne!(
            original,
            uid(
                "account_1",
                "calendar",
                "one@example.invalid",
                "http://localhost:9000/b/"
            )
        );
        assert_ne!(
            original,
            uid(
                "account_1",
                "contacts",
                "one@example.invalid",
                "http://localhost:9000/a/"
            )
        );
    }
}
