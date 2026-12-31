use geoa_proton::{Profile, SERVICES};
use gio::{DBusInterfaceSkeleton, DBusObjectSkeleton, prelude::*};
use glib::{ffi as g, gobject_ffi as obj, translate::from_glib_full};
use libloading::os::unix::Library;
use std::{
    ffi::{CStr, c_char},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
};

pub const FEATURES: [u32; 4] = [1 << 2, 1 << 3, 1 << 4, 1 << 8];
const KEYS: [&CStr; 4] = [
    c"MailEnabled",
    c"CalendarEnabled",
    c"ContactsEnabled",
    c"FilesEnabled",
];
const INTERFACES: [&str; 4] = [
    "org.gnome.OnlineAccounts.Mail",
    "org.gnome.OnlineAccounts.Calendar",
    "org.gnome.OnlineAccounts.Contacts",
    "org.gnome.OnlineAccounts.Files",
];
const STATE: &str = "org.luminusos.geoa.proton-switches";
const WATCH: &str = "org.luminusos.geoa.proton-mount";

type NewSkeleton = unsafe extern "C" fn() -> *mut gio::ffi::GDBusInterfaceSkeleton;
struct Api {
    new: [NewSkeleton; 4],
    write: unsafe extern "C" fn(*mut obj::GObject, *const c_char, i32),
    config: unsafe extern "C" fn() -> *mut g::GKeyFile,
    allowed: unsafe extern "C" fn(*mut g::GKeyFile, *const c_char, u32) -> i32,
}

impl Api {
    fn get() -> Option<&'static Self> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(|| {
            let lib = Library::this();
            // SAFETY: these symbols belong to the GOA 3.58 libraries already
            // linked into goa-daemon. Missing symbols fail the account build.
            unsafe {
                Some(Self {
                    new: [
                        *lib.get(b"goa_mail_skeleton_new").ok()?,
                        *lib.get(b"goa_calendar_skeleton_new").ok()?,
                        *lib.get(b"goa_contacts_skeleton_new").ok()?,
                        *lib.get(b"goa_files_skeleton_new").ok()?,
                    ],
                    write: *lib.get(b"goa_utils_keyfile_set_boolean").ok()?,
                    config: *lib.get(b"goa_util_open_goa_conf").ok()?,
                    allowed: *lib.get(b"goa_util_provider_feature_is_enabled").ok()?,
                })
            }
        })
        .as_ref()
    }

    fn allowed(&self) -> [bool; 4] {
        // SAFETY: GOA permits a null config and transfers its reference to us.
        unsafe {
            let file = (self.config)();
            let values = FEATURES.map(|flag| (self.allowed)(file, c"geoa".as_ptr(), flag) != 0);
            if !file.is_null() {
                g::g_key_file_unref(file);
            }
            values
        }
    }

    fn skeleton(&self, index: usize) -> DBusInterfaceSkeleton {
        // SAFETY: all four generated constructors return a full reference
        // to a GDBusInterfaceSkeleton subtype.
        unsafe { from_glib_full((self.new[index])()) }
    }
}

#[derive(Default)]
struct Switches {
    available: AtomicU8,
    loading: AtomicBool,
    generation: AtomicU64,
    sources: std::sync::Mutex<()>,
}

fn schedule(state: &Arc<Switches>, id: String, profile: Option<Profile>) -> u64 {
    let generation = state.generation.fetch_add(1, Ordering::AcqRel) + 1;
    let state = state.clone();
    drop(gio::spawn_blocking(move || {
        let Ok(_guard) = state.sources.lock() else {
            return;
        };
        if generation != state.generation.load(Ordering::Acquire) {
            return;
        }
        if let Err(reason) = super::sources::reconcile(&id, profile.as_ref()) {
            glib::g_warning!("geoa", "Falha ao atualizar fontes Proton: {}", reason);
        }
    }));
    generation
}

pub fn detach(object: &DBusObjectSkeleton) {
    if let Some(account) = DBusObjectExt::interface(object, "org.gnome.OnlineAccounts.Account")
        && let Some(api) = Api::get()
    {
        schedule(&switches(api, &account), account.property("id"), None);
    }
}

fn switches(api: &'static Api, account: &gio::DBusInterface) -> Arc<Switches> {
    // SAFETY: this module is the sole writer of STATE, on the GOA main context.
    if let Some(previous) = unsafe { account.data::<Arc<Switches>>(STATE) } {
        // SAFETY: the referenced account still owns its data.
        return unsafe { previous.as_ref().clone() };
    }
    let switches = Arc::new(Switches::default());
    // SAFETY: the tag always holds exactly Arc<Switches>.
    unsafe {
        account.set_data(STATE, switches.clone());
    }
    for (i, (property, _)) in SERVICES.into_iter().enumerate() {
        let state = switches.clone();
        account.connect_notify(Some(property), move |account, _| {
            if state.loading.load(Ordering::Acquire) {
                return;
            }
            let enabled = !account.property::<bool>(property);
            if enabled && state.available.load(Ordering::Acquire) & (1 << i) == 0 {
                account.set_property(property, true);
                let _ = gio::Subprocess::newv(
                    &[super::HELPER.as_ref(), "--proton".as_ref()],
                    gio::SubprocessFlags::NONE,
                );
                return;
            }
            // SAFETY: only a GoaAccount skeleton is connected; GOA copies
            // the static key and persists the inverse of the disabled flag.
            unsafe {
                (api.write)(
                    account.as_ptr().cast(),
                    KEYS[i].as_ptr(),
                    i32::from(enabled),
                );
            }
        });
    }
    switches
}

fn remove(object: &DBusObjectSkeleton, index: usize) {
    if DBusObjectExt::interface(object, INTERFACES[index]).is_some() {
        object.remove_interface_by_name(INTERFACES[index]);
    }
}

fn update(
    api: &Api,
    object: &DBusObjectSkeleton,
    index: usize,
    apply: impl FnOnce(&DBusInterfaceSkeleton),
) {
    if let Some(existing) = DBusObjectExt::interface(object, INTERFACES[index])
        .and_then(|i| i.downcast::<DBusInterfaceSkeleton>().ok())
    {
        apply(&existing);
    } else {
        let interface = api.skeleton(index);
        apply(&interface);
        object.add_interface(&interface);
    }
}

fn publish_mail(api: &Api, object: &DBusObjectSkeleton, p: &Profile) {
    if let Some(mail) = &p.mail
        && p.enabled[0]
    {
        update(api, object, 0, |interface| {
            interface.set_property("email-address", &p.email);
            interface.set_property("name", &p.email);
            for (protocol, port) in [("imap", mail.imap), ("smtp", mail.smtp)] {
                interface.set_property(&format!("{protocol}-supported"), true);
                interface.set_property(&format!("{protocol}-host"), format!("127.0.0.1:{port}"));
                interface.set_property(&format!("{protocol}-user-name"), &p.email);
                interface.set_property(&format!("{protocol}-use-ssl"), mail.implicit_tls);
                interface.set_property(&format!("{protocol}-use-tls"), !mail.implicit_tls);
            }
            interface.set_property("smtp-use-auth", true);
            interface.set_property("smtp-auth-plain", true);
        });
    } else {
        remove(object, 0);
    }
}

struct MountWatch {
    monitor: gio_unix::MountMonitor,
    handler: Option<glib::SignalHandlerId>,
}

impl Drop for MountWatch {
    fn drop(&mut self) {
        if let Some(id) = self.handler.take() {
            self.monitor.disconnect(id);
        }
    }
}

fn drive_watch(
    api: &'static Api,
    object: &DBusObjectSkeleton,
    state: &Arc<Switches>,
    generation: u64,
    id: String,
) {
    let monitor = gio_unix::MountMonitor::get();
    let weak = object.downgrade();
    let state = state.clone();
    let sequence = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let check = move || {
        let current = sequence.get().wrapping_add(1);
        sequence.set(current);
        let sequence = sequence.clone();
        let weak = weak.clone();
        let state = state.clone();
        let id = id.clone();
        glib::MainContext::ref_thread_default().spawn_local(async move {
            if current > 1 {
                glib::timeout_future(std::time::Duration::from_millis(350)).await;
            }
            let stale = || {
                generation != state.generation.load(Ordering::Acquire) || current != sequence.get()
            };
            if stale() {
                return;
            }
            let drive = gio::spawn_blocking(|| {
                let mounts = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
                if !mounts.contains(" - fuse.protondrive protondrive ") {
                    return None;
                }
                geoa_proton::drive::active().ok()
            })
            .await;
            let Some(object) = weak.upgrade() else { return };
            if stale() {
                return;
            }
            if let Ok(Some(drive)) = drive
                && drive.id == id
            {
                update(api, &object, 3, |files| {
                    files.set_property("uri", gio::File::for_path(drive.path).uri().as_str())
                });
            } else {
                remove(&object, 3);
            }
        });
    };
    check();
    let handler = monitor.connect_mounts_changed(move |_| check());
    // SAFETY: only this module sets WATCH. The handler holds a weak reference
    // to its owner and is disconnected when the account is rebuilt or removed.
    unsafe {
        object.set_data(
            WATCH,
            MountWatch {
                monitor,
                handler: Some(handler),
            },
        );
    }
}

pub fn publish(object: &DBusObjectSkeleton, file: &glib::KeyFile, section: &str) -> Option<()> {
    let api = Api::get()?;
    let account = DBusObjectExt::interface(object, "org.gnome.OnlineAccounts.Account")?;
    let state = switches(api, &account);
    let mut p = Profile::read(file, section);
    let mut mask = 0;
    state.loading.store(true, Ordering::Release);
    for (i, allowed) in api.allowed().into_iter().enumerate() {
        if allowed && p.configured(i) {
            mask |= 1 << i;
        }
        p.enabled[i] &= allowed;
        let property = SERVICES[i].0;
        if account.property::<bool>(property) == p.enabled[i] {
            account.set_property(property, !p.enabled[i]);
        }
    }
    state.available.store(mask, Ordering::Release);
    state.loading.store(false, Ordering::Release);
    let generation = schedule(&state, account.property("id"), Some(p.clone()));
    publish_mail(api, object, &p);
    for (i, endpoint) in [(1, p.calendar), (2, p.contacts)] {
        if let Some(uri) = endpoint
            && p.enabled[i]
        {
            update(api, object, i, |interface| {
                interface.set_property("uri", uri.as_str());
                interface.set_property("accept-ssl-errors", false);
            });
        } else {
            remove(object, i);
        }
    }
    if let Some(id) = p.drive_id
        && p.enabled[3]
    {
        drive_watch(api, object, &state, generation, id);
    } else {
        // SAFETY: WATCH is always a MountWatch in this module.
        unsafe {
            object.steal_data::<MountWatch>(WATCH);
        }
        remove(object, 3);
    }
    Some(())
}
