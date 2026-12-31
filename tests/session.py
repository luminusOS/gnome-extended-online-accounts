import os
from contextlib import ExitStack, contextmanager
from pathlib import Path
import resource
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]


def isolated():
    with tempfile.TemporaryDirectory(prefix="geoa-", dir=os.getenv("TMPDIR")) as d:
        base = Path(d)
        services = base / "services"
        services.mkdir()
        for name in ("org.gnome.OnlineAccounts", "org.gnome.Identity",
                     "org.gnome.evolution.dataserver.Sources5"):
            file = f"{name}.service"
            (services / file).symlink_to(Path("/usr/share/dbus-1/services") / file)
        config = base / "session.conf"
        config.write_text(f"""<busconfig>
        <type>session</type><listen>unix:tmpdir={base}</listen>
        <servicedir>{services}</servicedir><auth>EXTERNAL</auth>
        <policy context="default"><allow send_destination="*"/>
        <allow receive_sender="*"/><allow own="*"/></policy></busconfig>""")
        env = dict(PATH="/usr/bin:/bin", HOME=d, XDG_RUNTIME_DIR=d, TMPDIR=d,
                   GSETTINGS_BACKEND="memory", LC_ALL="C.UTF-8",
                   XDG_CURRENT_DESKTOP="GNOME", GIO_USE_VFS="local")
        if len(sys.argv) > 1 and not sys.argv[1].startswith("--"):
            env["GIO_EXTRA_MODULES"] = str(Path(sys.argv[1]).resolve(strict=True))
        if "--drive" in sys.argv:
            env["GEOA_UI_DRIVE"] = "1"
            if not any((Path(p)/"pdfs").exists() for p in ["/usr/bin","/usr/local/bin"]):
                dummy = base / ".local/bin/pdfs"
                dummy.parent.mkdir(parents=True)
                dummy.write_text("""#!/bin/sh
test "$1" = --json && test "$2" = status || exit 1
echo '{"logged_in":false,"mount":null}'
""")
                dummy.chmod(0o700)
                env["GEOA_TEST_PDFS"] = "1"
        if "--services" in sys.argv:
            env["GEOA_UI_SERVICES"] = "1"
        if "--ui" in sys.argv:
            env.update(GDK_BACKEND="wayland", WAYLAND_DISPLAY="wayland-geoa", GTK_A11Y="atspi",
                       LIBGL_ALWAYS_SOFTWARE="1", GSK_RENDERER="cairo", XDG_SESSION_TYPE="wayland",
                       GEOA_UI_TEST="1", LC_ALL="pt_BR.UTF-8")
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        result = subprocess.run(["dbus-run-session", "--config-file="+str(config), "--",
                                 sys.executable, "-B", __file__, "--private-bus"],
                                env=env, timeout=30, capture_output=True, text=True)
        print(result.stdout.strip())
        if result.returncode:
            print("\n".join(result.stderr.splitlines()[-25:]), file=sys.stderr)
        return result.returncode


def check():
    from gi.repository import Gio, GLib
    os.environ["DBUS_SYSTEM_BUS_ADDRESS"] = os.environ["DBUS_SESSION_BUS_ADDRESS"]
    assert Path.home() == Path(os.environ["XDG_RUNTIME_DIR"])
    assert Path.home().name.startswith("geoa-")
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    def supported(provider):
        return bus.call_sync("org.gnome.OnlineAccounts", "/org/gnome/OnlineAccounts/Manager",
                             "org.gnome.OnlineAccounts.Manager", "IsSupportedProvider",
                             GLib.Variant("(s)", (provider,)), GLib.VariantType.new("(b)"),
                             Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]
    assert supported("ms_graph") and not supported("geoa_missing")
    found = supported("geoa")
    print("GOA recognizes geoa:", found, flush=True)
    assert found == ("GIO_EXTRA_MODULES" in os.environ)
    if found:
        check_accounts(bus)
    if os.getenv("GEOA_UI_TEST"):
        check_panel(bus, found)


def check_accounts(bus):
    from gi.repository import Gio, GLib
    name = "org.gnome.OnlineAccounts"
    root = "/org/gnome/OnlineAccounts"

    def add(kind, address, settings):
        return bus.call_sync(name, root + "/Manager", name+".Manager", "AddAccount",
                             GLib.Variant("(sssa{sv}a{ss})", (kind, address, address, {}, settings)),
                             GLib.VariantType.new("(o)"), Gio.DBusCallFlags.NONE, 4000, None).unpack()[0]

    def objects():
        return bus.call_sync(name, root, "org.freedesktop.DBus.ObjectManager", "GetManagedObjects",
                             None, None, Gio.DBusCallFlags.NONE, 4000, None).unpack()[0]

    client = "ef11ace3-2222-4444-8000-222222222222"
    details = {k+"Enabled":"true" for k in ("Mail","Files","Calendar","Contacts")}
    details.update(OAuth2ClientId=client, OAuth2ClientSecret="", OAuth2RedirectUri="http://localhost:40001/",
                   OAuth2AuthorizationUri="https://example.invalid/authorize", OAuth2TokenUri="https://example.invalid/token")
    m = add("ms_graph", "work@example.invalid", details)
    d = add("geoa", "drive@example.invalid", {
        "ProtonEmail":"drive@example.invalid",
        "ImapPort":"1143", "SmtpPort":"1025", "MailEnabled":"true",
        "CalDavUri":"http://127.0.0.1:9842/cal/work/", "CalendarEnabled":"true",
        "CardDavUri":"https://127.0.0.1:9088/book/", "ContactsEnabled":"true",
        "FilesEnabled":"false","ProtonDriveId":"test-drive-id",
    })
    old = add("geoa","legacy@example.invalid",{})
    saved = objects()
    assert saved[d][name+".Account"]["ProviderName"] == "Proton"
    assert saved[old][name+".Account"]["ProviderName"] == "Proton"
    assert saved[old][name+".Account"]["MailDisabled"]
    assert not saved[old][name+".Account"]["FilesDisabled"]
    assert saved[d][name+".Mail"]["ImapHost"]=="127.0.0.1:1143"
    assert saved[d][name+".Mail"]["SmtpHost"]=="127.0.0.1:1025"
    assert saved[d][name+".Calendar"]["Uri"]=="http://127.0.0.1:9842/cal/work/"
    assert saved[d][name+".Contacts"]["Uri"]=="https://127.0.0.1:9088/book/"
    assert name+".Files" not in saved[d]
    assert name+".PasswordBased" not in saved[d]
    os.environ["GEOA_DIALOG_ID"]=saved[d][name+".Account"]["Id"]
    def sources():
        data=bus.call_sync("org.gnome.evolution.dataserver.Sources5",
                           "/org/gnome/evolution/dataserver/SourceManager",
                           "org.freedesktop.DBus.ObjectManager","GetManagedObjects",
                           None,None,Gio.DBusCallFlags.NONE,5000,None).unpack()[0]
        result={}
        for entry in data.values():
            props=entry.get("org.gnome.evolution.dataserver.Source",{})
            if not props.get("UID","").startswith("geoa-proton-"):
                continue
            key=GLib.KeyFile()
            key.load_from_data(props["Data"],len(props["Data"].encode()),GLib.KeyFileFlags.NONE)
            assert key.get_string("GEOA","AccountId")==os.environ["GEOA_DIALOG_ID"]
            assert not any(line.lower().startswith(("password=","secret=","token="))
                           for line in props["Data"].splitlines())
            result[key.get_string("GEOA","Role")]=key
        return result

    def check_sources(disable=None):
        until=time.monotonic()+5
        expected={k:(svc!=disable) for k,svc in [
            ("imap","Mail"),("smtp","Mail"),("identity","Mail"),("calendar","Calendar"),("contacts","Contacts")]}
        while True:
            items=sources()
            actual={r:k.get_boolean("Data Source","Enabled") for r,k in items.items()}
            if actual==expected:
                return items
            assert time.monotonic()<until,(expected,actual)
            time.sleep(.08)

    items=check_sources()
    assert items["imap"].get_string("Mail Account","BackendName")=="imapx"
    assert items["smtp"].get_string("Security","Method")=="starttls-on-standard-port"
    assert items["calendar"].get_string("WebDAV Backend","ResourcePath")=="/cal/work/"
    assert items["contacts"].get_string("Address Book","BackendName")=="carddav"
    for svc in ("Mail","Calendar","Contacts","Files"):
        path = old if svc=="Files" else d
        for disabled in (True,False):
            bus.call_sync(name,path,"org.freedesktop.DBus.Properties","Set",
                          GLib.Variant("(ssv)",(name+".Account",svc+"Disabled",GLib.Variant("b",disabled))),
                          None,Gio.DBusCallFlags.NONE,3000,None)
            until=time.monotonic()+3
            while True:
                current=objects()[path]
                if (current[name+".Account"][svc+"Disabled"]==disabled and
                        (svc=="Files" or (name+"."+svc in current) != disabled)):
                    break
                assert time.monotonic()<until,svc
                time.sleep(.05)
            config=GLib.KeyFile()
            config.load_from_file(str(Path.home()/".config/goa-1.0/accounts.conf"),GLib.KeyFileFlags.NONE)
            assert config.get_boolean("Account "+current[name+".Account"]["Id"],svc+"Enabled") != disabled
            assert objects()[m][name+".Account"][svc+"Disabled"] is False
            check_sources(svc if disabled else None)
    print("Proton: four persistent switches, legacy Drive and Microsoft preserved",flush=True)
    for feature in ("Mail","Files","Calendar","Contacts","OAuth2Based"):
        assert name+"."+feature in saved[m], feature
    assert saved[m][name+".Files"]["Uri"] == "onedrive://work@example.invalid/"
    print("Native GOA services: Mail, Files, Calendar, Contacts, OAuth2Based", flush=True)
    assert saved[m][name+".OAuth2Based"]["ClientId"] == client
    conf = (Path.home()/".config/goa-1.0/accounts.conf").read_text()
    assert "access_token" not in conf and "refresh_token" not in conf


@contextmanager
def managed(*argv):
    with subprocess.Popen(argv, stdout=subprocess.DEVNULL) as proc:
        try:
            yield proc
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(2)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


def check_panel(bus, enabled):
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, Gio, GLib

    def traverse(item, depth=0):
        if item is None or depth > 40:
            return
        yield item
        for index in range(min(item.get_child_count(), 120)):
            yield from traverse(item.get_child_at_index(index), depth + 1)

    def wait_for(labels):
        deadline = time.monotonic() + 6
        items = {}
        while time.monotonic() < deadline:
            time.sleep(.15)
            ctx = GLib.MainContext.default()
            while ctx.pending():
                ctx.iteration(False)
            try:
                items = {i.get_name(): i for i in traverse(Atspi.get_desktop(0))}
                if labels.issubset(items):
                    return items
            except GLib.Error:
                continue
        print("Current page:", [s for s in items if s][-18:])
        raise AssertionError(f"Missing controls: {labels.difference(items)}")

    def toggle(label):
        for w in traverse(Atspi.get_desktop(0)):
            if w.get_name()!=label or w.get_role()!=Atspi.Role.SWITCH:
                continue
            for k in range(w.get_n_actions()):
                if w.get_action_name(k)=="toggle" and w.do_action(k):
                    return
        raise AssertionError(f"No toggle: {label}")

    def activate(label):
        desktop = Atspi.get_desktop(0)
        for i in range(desktop.get_child_count()):
            widgets=list(traverse(desktop.get_child_at_index(i)))
            if not any(w.get_name() == "GNOME Extended Online Accounts" for w in widgets):
                continue
            for item in widgets:
                if item.get_name() in (label,"Configurar "+label) and item.get_role()==Atspi.Role.PUSH_BUTTON:
                    for k in range(item.get_n_actions()):
                        if item.get_action_name(k) in ("click","activate") and item.do_action(k):
                            return
                    print(label,[item.get_action_name(k) for k in range(item.get_n_actions())])
        raise AssertionError(f"No action: {label}")

    with ExitStack() as stack:
        display = os.environ["WAYLAND_DISPLAY"]
        stack.enter_context(managed("mutter","--headless","--wayland","--no-x11",
                                    "--virtual-monitor","1280x960","--wayland-display", display))
        stack.enter_context(managed("/usr/libexec/at-spi-bus-launcher"))
        subprocess.run(["gdbus","wait","--session","--timeout","3","org.a11y.Bus"],check=True)
        address = bus.call_sync("org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus","GetAddress",
                                None, GLib.VariantType.new("(s)"), Gio.DBusCallFlags.NONE, 3500, None).unpack()[0]
        stack.enter_context(managed("/usr/libexec/at-spi2-registryd"))
        subprocess.run(["gdbus","wait","--address",address,"--timeout","3","org.a11y.atspi.Registry"],check=True)
        Atspi.init()
        Atspi.set_timeout(700,700)
        stack.callback(Atspi.exit)
        deadline = time.monotonic()+3
        while not (Path.home()/display).exists() and time.monotonic()<deadline:
            time.sleep(.05)
        args = ["add","geoa"] if enabled else []
        if os.getenv("GEOA_UI_SERVICES"):
            args=[os.environ["GEOA_DIALOG_ID"]]
        stack.enter_context(managed("gnome-control-center","online-accounts",*args))
        if os.getenv("GEOA_UI_SERVICES"):
            wait_for({"Proton","Correio","Calendário","Contatos","Arquivos","Remover…"})
            expected={"Correio","Calendário","Contatos","Arquivos"}
            toggles={w.get_name():w for w in traverse(Atspi.get_desktop(0))
                     if w.get_role()==Atspi.Role.SWITCH and w.get_name() in expected}
            assert expected==set(toggles),list(toggles)
            print("Proton: native switches",sorted(toggles))
            for label,service in [("Correio","Mail"),("Calendário","Calendar"),("Contatos","Contacts"),("Arquivos","Files")]:
                assert toggles[label].get_state_set().contains(Atspi.StateType.SENSITIVE)
                initial=service!="Files"
                for enabled in (not initial,initial):
                    toggle(label)
                    deadline=time.monotonic()+3
                    while True:
                        key=GLib.KeyFile()
                        key.load_from_file(str(Path.home()/".config/goa-1.0/accounts.conf"), GLib.KeyFileFlags.NONE)
                        if key.get_boolean("Account "+os.environ["GEOA_DIALOG_ID"],service+"Enabled")==enabled:
                            break
                        assert time.monotonic()<deadline,(service,enabled)
                        time.sleep(.05)
            print("Proton: each native switch changed and restored the saved setting")
            return
        labels = {"Nextcloud","Microsoft 365"}
        if enabled:
            labels.update({"Outro","Proton","Gerenciar contas no GNOME", "work@example.invalid", "drive@example.invalid"})
        items = wait_for(labels)
        assert ("Outro" in items) == enabled
        print("Settings:", sorted(labels))
        if enabled and os.getenv("GEOA_UI_DRIVE"):
            activate("Proton")
            wait_for({"Abrir Proton Drive for Linux","Salvar conta Proton","Correio","Calendário","Contatos","Arquivos"})
            print("Proton: account setup controls accessible")
            activate("Salvar conta Proton")
            wait_for({"Selecione pelo menos um serviço do Proton."})
            print("Proton: empty configuration rejected")
            if os.getenv("GEOA_TEST_PDFS"):
                toggle("Arquivos")
                activate("Salvar conta Proton")
                wait_for({"Entre e desbloqueie a conta no Proton Drive for Linux."})
                toggle("Arquivos")
                print("Proton: inactive Drive rejected without blocking mail")
            email=next(w for w in traverse(Atspi.get_desktop(0))
                       if w.get_name()=="Endereço de e-mail" and w.get_role()==Atspi.Role.TEXT)
            assert email.set_text_contents("second@example.invalid")
            toggle("Correio")
            wait_for({"Porta IMAP","Porta SMTP"})
            activate("Salvar conta Proton")
            wait_for({"Conta Proton salva. Confira os serviços em Contas online.","second@example.invalid"})
            key=GLib.KeyFile()
            key.load_from_file(str(Path.home()/".config/goa-1.0/accounts.conf"),GLib.KeyFileFlags.NONE)
            groups=[g for g in key.get_groups()[0] if key.get_string(g,"Identity")=="second@example.invalid"]
            assert len(groups)==1 and key.get_boolean(groups[0],"MailEnabled")
            assert not key.get_boolean(groups[0],"FilesEnabled")
            print("Proton: created a separate mail-only account from the Rust form")
        elif enabled:
            activate("Microsoft 365")
            wait_for({"Entrar com a Microsoft","OneDrive","Contatos"})
            activate("Entrar com a Microsoft")
            wait_for({"Use os dois IDs do Microsoft Entra no formato 00000000-0000-0000-0000-000000000000."})
            print("Microsoft form: empty identifiers rejected before opening the browser")


if __name__ == "__main__":
    if sys.argv[1:] == ["--private-bus"]:
        check()
    else:
        sys.exit(isolated())
