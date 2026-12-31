mod services;
mod sources;
use gio::ffi as io;
use glib::{ffi as g, gobject_ffi as obj};
use std::{
    ffi::{CStr, OsStr, c_char, c_void},
    ptr,
};

const POINT: &CStr = c"goa-backend-provider";
const HELPER: &str = match option_env!("GEOA_HELPER") {
    Some(path) => path,
    None => "/usr/libexec/gnome-extended-online-accounts",
};

type Ptr = *mut c_void;
type Slot = obj::GCallback;
type Remove = unsafe extern "C" fn(Ptr, Ptr, Ptr, io::GAsyncReadyCallback, Ptr);
static PARENT_REMOVE: std::sync::OnceLock<Remove> = std::sync::OnceLock::new();
type Add = unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr, io::GAsyncReadyCallback, Ptr);
type Refresh = unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr, Ptr, io::GAsyncReadyCallback, Ptr);
type Build = unsafe extern "C" fn(
    Ptr,
    Ptr,
    *mut g::GKeyFile,
    *const c_char,
    Ptr,
    i32,
    *mut *mut g::GError,
) -> i32;
type Ensure = unsafe extern "C" fn(Ptr, Ptr, *mut i32, Ptr, *mut *mut g::GError) -> i32;

// GOA 3.58 keeps this vtable in goaprovider-priv.h. Reject mismatched layouts
// before registering a type in either the daemon or the settings process.
#[repr(C)]
struct ProviderClass {
    parent: obj::GObjectClass,
    add: Add,
    refresh: Refresh,
    features: extern "C" fn(Ptr) -> u32,
    group: extern "C" fn(Ptr) -> u32,
    name: unsafe extern "C" fn(Ptr, Ptr) -> *mut c_char,
    kind: extern "C" fn(Ptr) -> *const c_char,
    build: Build,
    ensure: Ensure,
    generation: Slot,
    icon: unsafe extern "C" fn(Ptr, Ptr) -> *mut io::GIcon,
    account_finish: [Slot; 2],
    remove: Remove,
    remaining: [Slot; 3],
}

extern "C" fn kind(_: Ptr) -> *const c_char {
    c"geoa".as_ptr()
}
extern "C" fn zero(_: Ptr) -> u32 {
    0
}

unsafe extern "C" fn name(_: Ptr, _: Ptr) -> *mut c_char {
    let title = c"Proton";
    // SAFETY: GOA takes ownership of a GLib-allocated string.
    unsafe { g::g_strdup(title.as_ptr()) }
}

unsafe extern "C" fn icon(_: Ptr, object: Ptr) -> *mut io::GIcon {
    let icon = if object.is_null() {
        c"list-add-symbolic"
    } else {
        c"goa-account-symbolic"
    };
    // SAFETY: GThemedIcon implements GIcon and GOA takes the full reference.
    unsafe { io::g_themed_icon_new(icon.as_ptr()).cast() }
}

unsafe fn launch(provider: Ptr, callback: io::GAsyncReadyCallback, data: Ptr, proton: bool) {
    let mut argv = vec![OsStr::new(HELPER)];
    if proton {
        argv.push(OsStr::new("--proton"));
    }
    let started = gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE).is_ok();
    // The helper owns the dialog and reports new accounts through the GOA
    // object manager. Returning a null success object would crash Settings.
    let (code, message) = if started {
        (
            io::G_IO_ERROR_CANCELLED,
            c"Continued in GNOME Extended Online Accounts",
        )
    } else {
        (
            io::G_IO_ERROR_FAILED,
            c"Unable to launch GNOME Extended Online Accounts",
        )
    };
    // SAFETY: the virtual method supplies a live provider and callback pair;
    // g_task_report_error takes the error and retains the source object.
    unsafe {
        let error = g::g_error_new_literal(io::g_io_error_quark(), code, message.as_ptr());
        io::g_task_report_error(provider.cast(), callback, data, ptr::null_mut(), error);
    }
}

unsafe extern "C" fn add(
    provider: Ptr,
    _: Ptr,
    _: Ptr,
    _: Ptr,
    cb: io::GAsyncReadyCallback,
    data: Ptr,
) {
    // SAFETY: forward the arguments of the add_account virtual method.
    unsafe { launch(provider, cb, data, false) }
}

unsafe extern "C" fn refresh(
    provider: Ptr,
    _: Ptr,
    _: Ptr,
    _: Ptr,
    _: Ptr,
    cb: io::GAsyncReadyCallback,
    data: Ptr,
) {
    // SAFETY: forward the arguments of the refresh_account virtual method.
    unsafe { launch(provider, cb, data, true) }
}

extern "C" fn features(_: Ptr) -> u32 {
    services::FEATURES.iter().fold(1 << 1, |a, b| a | b)
}

unsafe extern "C" fn build(
    _: Ptr,
    object: Ptr,
    file: *mut g::GKeyFile,
    group: *const c_char,
    _: Ptr,
    _: i32,
    error: *mut *mut g::GError,
) -> i32 {
    // SAFETY: GOA owns these non-null objects for the duration of build_object.
    let result = std::panic::catch_unwind(|| unsafe {
        use glib::translate::from_glib_none;
        let skeleton: gio::DBusObjectSkeleton =
            from_glib_none(object.cast::<io::GDBusObjectSkeleton>());
        let key_file: glib::KeyFile = from_glib_none(file);
        let section = CStr::from_ptr(group).to_str().ok()?;
        services::publish(&skeleton, &key_file, section)
    });
    if !matches!(result, Ok(Some(()))) {
        // SAFETY: GOA supplied the optional error output.
        unsafe {
            g::g_set_error_literal(
                error,
                io::g_io_error_quark(),
                io::G_IO_ERROR_FAILED,
                c"Não foi possível configurar os serviços Proton.".as_ptr(),
            );
        }
        return g::GFALSE;
    }
    g::GTRUE
}

unsafe extern "C" fn remove(
    provider: Ptr,
    object: Ptr,
    cancellable: Ptr,
    callback: io::GAsyncReadyCallback,
    data: Ptr,
) {
    // SAFETY: remove_account receives the live GoaObjectSkeleton. Leave its
    // lifetime and the async completion contract with the original handler.
    let _ = std::panic::catch_unwind(|| unsafe {
        let skeleton: gio::DBusObjectSkeleton =
            glib::translate::from_glib_none(object.cast::<io::GDBusObjectSkeleton>());
        services::detach(&skeleton);
    });
    if let Some(parent) = PARENT_REMOVE.get() {
        unsafe {
            parent(provider, object, cancellable, callback, data);
        }
    }
}

unsafe extern "C" fn ensure(
    _: Ptr,
    _: Ptr,
    expires: *mut i32,
    _: Ptr,
    _: *mut *mut g::GError,
) -> i32 {
    // Credentials belong to the individual bridges. Reporting a Drive outage
    // as an account-wide auth failure would disable all four GNOME switches.
    if !expires.is_null() {
        // SAFETY: this optional out parameter is writable during the callback.
        unsafe {
            *expires = 0;
        }
    }
    g::GTRUE
}

unsafe extern "C" fn init(class: Ptr, _: Ptr) {
    let table = class.cast::<ProviderClass>();
    // SAFETY: this is the exclusive class-init callback, after the size check.
    // Assign fields individually: the parent's abstract slots start out null.
    unsafe {
        (*table).add = add;
        (*table).refresh = refresh;
        (*table).kind = kind;
        (*table).name = name;
        (*table).group = zero;
        (*table).features = features;
        (*table).icon = icon;
        (*table).build = build;
        (*table).ensure = ensure;
        let _ = PARENT_REMOVE.set((*table).remove);
        (*table).remove = remove;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn g_io_geoa_query() -> *mut *mut c_char {
    // SAFETY: g_strdupv copies the null-terminated array before it leaves scope.
    unsafe { g::g_strdupv([POINT.as_ptr().cast_mut(), ptr::null_mut()].as_mut_ptr()) }
}

/// # Safety
/// GIO must supply the live type module being initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn g_io_geoa_load(module: *mut io::GIOModule) {
    // SAFETY: GIO owns the point and module for the registration call.
    unsafe {
        let point = io::g_io_extension_point_lookup(POINT.as_ptr());
        if point.is_null() || module.is_null() {
            return;
        }
        let base = io::g_io_extension_point_get_required_type(point);
        if base == 0 || base != obj::g_type_from_name(c"GoaProvider".as_ptr()) {
            return;
        }
        let mut query = std::mem::zeroed::<obj::GTypeQuery>();
        obj::g_type_query(base, &mut query);
        if query.class_size as usize != size_of::<ProviderClass>()
            || query.instance_size as usize != size_of::<obj::GObject>()
        {
            return;
        }
        let info = obj::GTypeInfo {
            class_size: query.class_size as u16,
            instance_size: query.instance_size as u16,
            class_init: Some(init),
            ..std::mem::zeroed()
        };
        let ty = obj::g_type_module_register_type(
            module.cast(),
            base,
            c"GeoaProvider".as_ptr(),
            &info,
            0,
        );
        if ty != 0 {
            io::g_io_extension_point_implement(POINT.as_ptr(), ty, kind(ptr::null_mut()), 0);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn g_io_geoa_unload(_: *mut io::GIOModule) {}
