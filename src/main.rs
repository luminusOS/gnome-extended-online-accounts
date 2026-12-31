mod goa;
mod microsoft;
mod proton;

use adw::prelude::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const APP_NAME: &str = "GNOME Extended Online Accounts";

fn main() -> glib::ExitCode {
    glib::set_application_name(APP_NAME);
    let app = adw::Application::builder()
        .application_id("org.luminusos.ExtendedOnlineAccounts")
        .build();
    let proton = std::env::args_os().any(|s| s == "--proton");
    app.connect_activate(move |app| {
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        window(app, proton);
    });
    app.run_with_args(&["gnome-extended-online-accounts"])
}

fn window(app: &adw::Application, proton: bool) {
    let builder = gtk::Builder::from_string(include_str!("window.ui"));
    let window: adw::ApplicationWindow = builder.object("window").unwrap();
    let navigation: adw::NavigationView = builder.object("navigation").unwrap();
    let settings: adw::ActionRow = builder.object("settings").unwrap();
    let message: gtk::Label = builder.object("message").unwrap();
    let busy: gtk::Box = builder.object("busy").unwrap();
    let cancel: gtk::Button = builder.object("cancel").unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    window.set_application(Some(app));
    if proton {
        navigation.push_by_tag("proton");
    }
    settings.connect_activated(glib::clone!(
        #[weak]
        message,
        move |_| {
            if gio::Subprocess::newv(
                &["gnome-control-center".as_ref(), "online-accounts".as_ref()],
                gio::SubprocessFlags::NONE,
            )
            .is_err()
            {
                status(&message, "Não foi possível abrir as Configurações.");
            }
        }
    ));
    navigation.connect_visible_page_notify(glib::clone!(
        #[weak]
        message,
        move |_| {
            message.set_visible(false);
        }
    ));
    cancel.connect_clicked(glib::clone!(
        #[strong]
        cancelled,
        move |_| {
            cancelled.store(true, Ordering::Release);
        }
    ));
    window.connect_close_request(glib::clone!(
        #[strong]
        cancelled,
        move |_| {
            cancelled.store(true, Ordering::Release);
            glib::Propagation::Proceed
        }
    ));
    let ui = Ui {
        navigation: navigation.downgrade(),
        message,
        busy,
        cancelled,
    };
    bind_actions(&builder, &ui);
    window.present();
}

fn status(label: &gtk::Label, text: &str) {
    label.set_label(text);
    label.set_visible(true);
}

#[derive(Clone)]
struct Ui {
    navigation: glib::WeakRef<adw::NavigationView>,
    message: gtk::Label,
    busy: gtk::Box,
    cancelled: Arc<AtomicBool>,
}

impl Ui {
    fn run(
        &self,
        text: &str,
        work: impl FnOnce(Arc<AtomicBool>, async_channel::Sender<String>) -> goa::Result<&'static str>
        + Send
        + 'static,
    ) {
        let Some(navigation) = self.navigation.upgrade() else {
            return;
        };
        if self.busy.is_visible() {
            return;
        }
        self.cancelled.store(false, Ordering::Release);
        navigation.set_sensitive(false);
        self.busy.set_visible(true);
        status(&self.message, text);
        let ui = self.clone();
        let (tx, rx) = async_channel::unbounded();
        let cancelled = self.cancelled.clone();
        std::thread::spawn(move || {
            let result = work(cancelled, tx.clone());
            let _ = tx.send_blocking(result.unwrap_or_else(|e| e).to_owned());
        });
        glib::spawn_future_local(async move {
            while let Ok(text) = rx.recv().await {
                status(&ui.message, &text);
            }
            ui.busy.set_visible(false);
            navigation.set_sensitive(true);
        });
    }
}

fn bind_actions(builder: &gtk::Builder, ui: &Ui) {
    proton::bind(builder, ui);
    let login: gtk::Button = builder.object("login").unwrap();
    let tenant: adw::EntryRow = builder.object("tenant").unwrap();
    let client: adw::EntryRow = builder.object("client").unwrap();
    let device: adw::SwitchRow = builder.object("device").unwrap();
    let reconnect: adw::SwitchRow = builder.object("reconnect").unwrap();
    let services: [adw::SwitchRow; 4] =
        ["files", "mail", "calendar", "contacts"].map(|name| builder.object(name).unwrap());
    let ui = ui.clone();
    login.connect_clicked(move |_| {
        let selection = services.each_ref().map(|row| row.is_active());
        let request = microsoft::Registration::new(&tenant.text(), &client.text(), selection);
        let use_device = device.is_active();
        let update = reconnect.is_active();
        match request {
            Err(e) => status(&ui.message, e),
            Ok(reg) => ui.run("Aguardando a Microsoft…", move |stop, progress| {
                microsoft::connect(reg, use_device, update, &stop, progress)
            }),
        }
    });
}
