use crate::{
    Ui,
    goa::{Account, Manager},
    status,
};
use adw::prelude::*;
use geoa_proton::{Mail, Profile, Result, address, collection, drive, port, username};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone)]
struct Saved {
    id: String,
    identity: String,
    profile: Profile,
}

fn saved_accounts() -> Vec<Saved> {
    let file = glib::KeyFile::new();
    let path = glib::user_config_dir().join("goa-1.0/accounts.conf");
    if file.load_from_file(path, glib::KeyFileFlags::NONE).is_err() {
        return vec![];
    }
    file.groups()
        .iter()
        .filter_map(|group| {
            let id = group.strip_prefix("Account ")?;
            if file.string(group, "Provider").ok()?.as_str() != "geoa" {
                return None;
            }
            let identity = file.string(group, "Identity").ok()?.to_string();
            Some(Saved {
                id: id.into(),
                identity,
                profile: Profile::read(&file, group),
            })
        })
        .collect()
}

#[derive(Clone)]
struct Form {
    email: adw::EntryRow,
    services: [adw::SwitchRow; 4],
    imap: adw::EntryRow,
    smtp: adw::EntryRow,
    tls: adw::SwitchRow,
    urls: [adw::EntryRow; 2],
    users: [adw::EntryRow; 2],
}

impl Form {
    fn new(builder: &gtk::Builder) -> Self {
        let form = Self {
            email: builder.object("proton_email").unwrap(),
            services: [
                "proton_mail",
                "proton_calendar",
                "proton_contacts",
                "proton_files",
            ]
            .map(|id| builder.object(id).unwrap()),
            imap: builder.object("imap").unwrap(),
            smtp: builder.object("smtp").unwrap(),
            tls: builder.object("implicit_tls").unwrap(),
            urls: ["caldav", "carddav"].map(|id| builder.object(id).unwrap()),
            users: ["calendar_user", "contacts_user"].map(|id| builder.object(id).unwrap()),
        };
        for (index, fields) in [
            (
                0,
                vec![
                    form.imap.upcast_ref::<gtk::Widget>(),
                    form.smtp.upcast_ref(),
                    form.tls.upcast_ref(),
                ],
            ),
            (
                1,
                vec![form.urls[0].upcast_ref(), form.users[0].upcast_ref()],
            ),
            (
                2,
                vec![form.urls[1].upcast_ref(), form.users[1].upcast_ref()],
            ),
        ] {
            for field in fields {
                form.services[index]
                    .bind_property("active", field, "visible")
                    .sync_create()
                    .build();
            }
        }
        form
    }

    fn fill(&self, selected: Option<&Saved>) {
        let p = selected.map(|s| &s.profile);
        let email = p.map_or("", |p| p.email.as_str());
        self.email.set_text(email);
        self.email.set_editable(email.is_empty());
        for (i, switch) in self.services.iter().enumerate() {
            switch.set_active(p.is_some_and(|p| p.enabled[i]));
        }
        let mail = p.and_then(|p| p.mail.as_ref());
        self.imap
            .set_text(&mail.map_or(1143, |m| m.imap).to_string());
        self.smtp
            .set_text(&mail.map_or(1025, |m| m.smtp).to_string());
        self.tls.set_active(mail.is_some_and(|m| m.implicit_tls));
        self.urls[0].set_text(
            p.and_then(|p| p.calendar.as_ref())
                .map_or("", |u| u.as_str()),
        );
        self.urls[1].set_text(
            p.and_then(|p| p.contacts.as_ref())
                .map_or("", |u| u.as_str()),
        );
        for (i, entry) in self.users.iter().enumerate() {
            entry.set_text(p.map_or("", |p| p.dav_users[i].as_str()));
        }
    }

    fn profile(&self, previous: Option<&Saved>) -> Result<Profile> {
        let enabled = self.services.each_ref().map(|s| s.is_active());
        if previous.is_none() && !enabled.contains(&true) {
            return Err("Selecione pelo menos um serviço do Proton.");
        }
        let email = if self.email.text().trim().is_empty() && enabled == [false, false, false, true]
        {
            String::new()
        } else {
            address(&self.email.text())?
        };
        let old = previous.map(|s| &s.profile);
        let mail = if enabled[0] {
            let imap = port(&self.imap.text())?;
            let smtp = port(&self.smtp.text())?;
            if imap == smtp {
                return Err("Use portas diferentes para IMAP e SMTP.");
            }
            Some(Mail {
                imap,
                smtp,
                implicit_tls: self.tls.is_active(),
            })
        } else {
            old.and_then(|p| p.mail.clone())
        };
        let calendar = if enabled[1] {
            Some(collection(&self.urls[0].text())?)
        } else {
            old.and_then(|p| p.calendar.clone())
        };
        let contacts = if enabled[2] {
            Some(collection(&self.urls[1].text())?)
        } else {
            old.and_then(|p| p.contacts.clone())
        };
        Ok(Profile {
            email,
            mail,
            calendar,
            contacts,
            enabled,
            dav_users: [
                username(&self.users[0].text())?,
                username(&self.users[1].text())?,
            ],
            drive_id: old.and_then(|p| p.drive_id.clone()),
        })
    }
}

fn associate_drive(profile: &mut Profile, active: &drive::ActiveDrive) -> Result<()> {
    let matches = if let Some(expected) = &profile.drive_id {
        expected == &active.id
    } else {
        profile.email.is_empty() || profile.email.eq_ignore_ascii_case(&active.username)
    };
    if !matches {
        return Err(
            "A pasta montada pertence a outra conta. Confira a conta ativa no Proton Drive for Linux.",
        );
    }
    if profile.email.is_empty() {
        profile.email = address(&active.username)?;
    }
    profile.drive_id = Some(active.id.clone());
    Ok(())
}

fn save(mut profile: Profile, previous: Option<Saved>, stop: &AtomicBool) -> Result<&'static str> {
    let goa = Manager::connect("geoa")?;
    let active = if profile.enabled[3] {
        let drive = drive::active()?;
        associate_drive(&mut profile, &drive)?;
        Some(drive)
    } else {
        None
    };
    if stop.load(Ordering::Acquire) {
        return Err("Operação cancelada.");
    }
    let mut details = profile.details();
    let identity = if let Some(saved) = &previous {
        details.insert("Id".into(), saved.id.clone());
        saved.identity.clone()
    } else {
        profile.email.clone()
    };
    goa.save(
        Account {
            provider: "geoa",
            identity,
            label: profile.email,
            credentials: Default::default(),
            details,
        },
        previous.is_some(),
    )?;
    if let Some(drive) = active {
        let current = drive::active()?;
        if current.id != drive.id || current.path != drive.path || stop.load(Ordering::Acquire) {
            return Err("Conta salva. A abertura da pasta foi cancelada.");
        }
        gio::AppInfo::launch_default_for_uri(
            &gio::File::for_path(current.path).uri(),
            gio::AppLaunchContext::NONE,
        )
        .map_err(|_| "Conta salva. Não foi possível abrir o Arquivos.")?;
    }
    Ok("Conta Proton salva. Confira os serviços em Contas online.")
}

fn selected(row: &adw::ComboRow, accounts: &RefCell<Vec<Saved>>) -> Option<Saved> {
    let index = (row.selected() as usize).checked_sub(1)?;
    accounts.borrow().get(index).cloned()
}

pub fn bind(builder: &gtk::Builder, ui: &Ui) {
    let page: adw::PreferencesPage = builder.object("proton_page").unwrap();
    let combo: adw::ComboRow = builder.object("proton_account").unwrap();
    let accounts = Rc::new(RefCell::new(Vec::new()));
    let form = Form::new(builder);
    page.connect_map(glib::clone!(
        #[weak]
        combo,
        #[strong]
        form,
        #[strong]
        accounts,
        move |page| {
            page.set_sensitive(false);
            let page = page.clone();
            let form = form.clone();
            let accounts = accounts.clone();
            glib::spawn_future_local(async move {
                let saved = gio::spawn_blocking(saved_accounts)
                    .await
                    .unwrap_or_default();
                let model = gtk::StringList::new(&["Nova conta"]);
                for item in &saved {
                    model.append(if item.profile.email.is_empty() {
                        "Proton Drive"
                    } else {
                        &item.profile.email
                    });
                }
                accounts.replace(saved);
                combo.set_model(Some(&model));
                combo.set_selected(0);
                form.fill(None);
                page.set_sensitive(true);
            });
        }
    ));
    combo.connect_selected_notify(glib::clone!(
        #[strong]
        form,
        #[strong]
        accounts,
        move |row| {
            form.fill(selected(row, &accounts).as_ref());
        }
    ));
    let launch: gtk::Button = builder.object("proton_login").unwrap();
    let message = ui.message.clone();
    launch.connect_clicked(move |_| {
        let result = drive::app_path().and_then(|p| {
            gio::Subprocess::newv(&[p.as_os_str()], gio::SubprocessFlags::NONE)
                .map_err(|_| "Não foi possível abrir o Proton Drive for Linux.")
        });
        status(
            &message,
            if let Err(e) = result {
                e
            } else {
                "Após montar a pasta, ative Arquivos e salve a conta."
            },
        );
    });
    let save_button: gtk::Button = builder.object("proton_link").unwrap();
    let ui = ui.clone();
    save_button.connect_clicked(move |_| {
        let previous = selected(&combo, &accounts);
        match form.profile(previous.as_ref()) {
            Err(e) => status(&ui.message, e),
            Ok(profile) => ui.run("Configurando a conta Proton…", move |stop, _| {
                save(profile, previous, &stop)
            }),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_link_drive_with_matching_address_or_stable_identity() {
        let file = glib::KeyFile::new();
        file.set_string("test", "ProtonEmail", "me@example.invalid");
        let mut p = Profile::read(&file, "test");
        let mut active = drive::ActiveDrive {
            id: "a".into(),
            username: "other@example.invalid".into(),
            path: "/home/test/Drive".into(),
        };
        assert!(associate_drive(&mut p, &active).is_err());
        active.username = "ME@example.invalid".into();
        associate_drive(&mut p, &active).unwrap();
        active.id = "b".into();
        assert!(associate_drive(&mut p, &active).is_err());
    }
}
