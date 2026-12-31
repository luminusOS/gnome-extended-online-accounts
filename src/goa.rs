use gio::DBusCallFlags;
use glib::{Variant, prelude::*, variant::ObjectPath};
use std::collections::HashMap;

const BUS: &str = "org.gnome.OnlineAccounts";
const ROOT: &str = "/org/gnome/OnlineAccounts";
const MANAGER: &str = "/org/gnome/OnlineAccounts/Manager";
const ACCOUNT: &str = "org.gnome.OnlineAccounts.Account";
const OAUTH: &str = "org.gnome.OnlineAccounts.OAuth2Based";
type Properties = HashMap<String, Variant>;
type Interfaces = HashMap<String, Properties>;
type Objects = HashMap<ObjectPath, Interfaces>;
pub type Result<T> = std::result::Result<T, &'static str>;

pub struct Account {
    pub provider: &'static str,
    pub identity: String,
    pub label: String,
    pub credentials: Properties,
    pub details: HashMap<String, String>,
}

impl Account {
    fn parameters(&self) -> Variant {
        (
            self.provider,
            self.identity.as_str(),
            self.label.as_str(),
            &self.credentials,
            &self.details,
        )
            .to_variant()
    }

    fn existing<'a>(&self, objects: &'a Objects) -> Option<&'a Interfaces> {
        objects.values().find(|interfaces| {
            let Some(account) = interfaces.get(ACCOUNT) else {
                return false;
            };
            value(account, "ProviderType") == Some(self.provider)
                && value(account, "Identity").is_some_and(|id| {
                    if self.provider == "ms_graph" {
                        id.eq_ignore_ascii_case(&self.identity)
                    } else {
                        id == self.identity
                    }
                })
        })
    }

    fn prepare(&mut self, objects: &Objects, reconnect: bool) -> Result<()> {
        let Some(existing) = self.existing(objects) else {
            if reconnect {
                return Err("Entre com a mesma conta que deseja reconectar.");
            }
            if self.details.contains_key("Id") {
                return Err("Identificador inesperado para uma conta nova.");
            }
            return Ok(());
        };
        if !reconnect {
            return Err(if self.provider == "geoa" {
                "Esta conta já existe. Selecione-a na lista para alterar os serviços."
            } else {
                "Esta conta já existe. Para atualizar o acesso, selecione “Reconectar conta existente”."
            });
        }
        if self.provider == "ms_graph" {
            let previous = existing.get(OAUTH).and_then(|p| value(p, "ClientId"));
            if previous.is_none()
                || previous != self.details.get("OAuth2ClientId").map(String::as_str)
            {
                return Err(
                    "A conta usa outro registro de aplicativo. Gerencie-a nas Configurações.",
                );
            }
        }
        let id = value(&existing[ACCOUNT], "Id")
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            .ok_or("Identificador de conta inválido.")?;
        if self.provider == "geoa" && self.details.get("Id").map(String::as_str) != Some(id) {
            return Err("O vínculo Proton mudou. Reabra a conta e confira a identidade.");
        }
        self.details.insert("Id".into(), id.into());
        Ok(())
    }
}

fn value<'a>(props: &'a Properties, name: &str) -> Option<&'a str> {
    props.get(name)?.str()
}

pub struct Manager(gio::DBusConnection);

impl Manager {
    pub fn connect(provider: &str) -> Result<Self> {
        let manager = Self(
            gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
                .map_err(|_| "Não foi possível acessar a sessão do GNOME.")?,
        );
        let supported = manager.manager_call("IsSupportedProvider", &(provider,).to_variant())?;
        if supported.get::<(bool,)>() != Some((true,)) {
            return Err(if provider == "geoa" {
                "O módulo GIO não está disponível. Verifique a instalação e reinicie a sessão."
            } else {
                "O provedor Microsoft 365 está desativado ou indisponível no GNOME."
            });
        }
        Ok(manager)
    }

    fn manager_call(&self, method: &str, params: &Variant) -> Result<Variant> {
        self.0.call_sync(Some(BUS), MANAGER, "org.gnome.OnlineAccounts.Manager", method, Some(params),
            None, DBusCallFlags::NONE, 60_000, gio::Cancellable::NONE)
            .map_err(|_| "O GNOME não concluiu a operação. Confira Contas online antes de tentar novamente.")
    }

    fn objects(&self) -> Result<Objects> {
        self.0
            .call_sync(
                Some(BUS),
                ROOT,
                "org.freedesktop.DBus.ObjectManager",
                "GetManagedObjects",
                None,
                None,
                DBusCallFlags::NONE,
                10_000,
                gio::Cancellable::NONE,
            )
            .ok()
            .and_then(|v| v.get::<(Objects,)>().map(|t| t.0))
            .ok_or("Não foi possível listar as contas nesta sessão.")
    }

    pub fn save(&self, mut account: Account, reconnect: bool) -> Result<()> {
        let objects = self.objects()?;
        if account.provider == "geoa"
            && objects.values().any(|i| {
                let Some(registered) = i.get(ACCOUNT) else {
                    return false;
                };
                value(registered, "ProviderType") == Some("geoa")
                    && value(registered, "Identity") != Some(account.identity.as_str())
                    && value(registered, "PresentationIdentity")
                        .is_some_and(|name| name.eq_ignore_ascii_case(&account.label))
            })
        {
            return Err("Já existe um vínculo Proton para esse endereço. Selecione-o na lista.");
        }
        account.prepare(&objects, reconnect)?;
        let path = self
            .manager_call("AddAccount", &account.parameters())?
            .get::<(ObjectPath,)>()
            .ok_or("Resposta inválida do GNOME.")?
            .0;
        if account.provider == "ms_graph" {
            // GOA can accept AddAccount even when Secret Service failed to store the tokens.
            self.0.call_sync(Some(BUS), path.as_str(), ACCOUNT, "EnsureCredentials",
                None, None, DBusCallFlags::NONE, 30_000, gio::Cancellable::NONE)
                .map_err(|_| "Conta cadastrada, mas o GNOME não confirmou o acesso. Verifique o chaveiro e reconecte a conta.")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn microsoft() -> Account {
        Account {
            provider: "ms_graph",
            identity: "me@example.invalid".into(),
            label: "me@example.invalid".into(),
            credentials: HashMap::from([("refresh_token".into(), "fake-secret".to_variant())]),
            details: HashMap::from([("OAuth2ClientId".into(), "app-a".into())]),
        }
    }

    fn existing() -> Objects {
        let props = HashMap::from([
            ("ProviderType".into(), "ms_graph".to_variant()),
            ("Identity".into(), "ME@example.invalid".to_variant()),
            ("Id".into(), "account_1".to_variant()),
        ]);
        let auth = HashMap::from([("ClientId".into(), "app-a".to_variant())]);
        HashMap::from([(
            ObjectPath::try_from("/test").unwrap(),
            HashMap::from([(ACCOUNT.into(), props), (OAUTH.into(), auth)]),
        )])
    }

    #[test]
    fn add_account_uses_separate_secret_and_public_dictionaries() {
        let params = microsoft().parameters();
        assert_eq!(params.type_().as_str(), "(sssa{sv}a{ss})");
        assert!(params.child_value(3).print(false).contains("fake-secret"));
        assert!(!params.child_value(4).print(false).contains("fake-secret"));
    }

    #[test]
    fn reconnect_requires_consent_same_identity_and_same_client() {
        let mut item = microsoft();
        assert!(item.prepare(&existing(), false).is_err());
        assert!(item.prepare(&Objects::new(), true).is_err());
        item.details.insert("OAuth2ClientId".into(), "app-b".into());
        assert!(item.prepare(&existing(), true).is_err());
        assert!(!item.details.contains_key("Id"));
        let mut reconnect = microsoft();
        reconnect.prepare(&existing(), true).unwrap();
        assert_eq!(reconnect.details["Id"], "account_1");
    }

    #[test]
    fn proton_updates_only_the_explicitly_selected_account() {
        let mut objects = existing();
        let props = objects
            .values_mut()
            .next()
            .unwrap()
            .get_mut(ACCOUNT)
            .unwrap();
        props.insert("ProviderType".into(), "geoa".to_variant());
        props.insert("Identity".into(), "previous-drive-id".to_variant());
        let mut account = Account {
            provider: "geoa",
            identity: "previous-drive-id".into(),
            label: "me@example.invalid".into(),
            credentials: Properties::new(),
            details: HashMap::new(),
        };
        assert!(account.prepare(&objects, false).is_err());
        account
            .details
            .insert("Id".to_owned(), "account_2".to_owned());
        assert!(account.prepare(&objects, true).is_err());
        assert!(account.prepare(&Objects::new(), false).is_err());
        account
            .details
            .insert("Id".to_owned(), "account_1".to_owned());
        account.prepare(&objects, true).unwrap();
    }
}
