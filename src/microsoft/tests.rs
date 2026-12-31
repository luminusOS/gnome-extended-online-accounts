use super::*;
use std::{cell::RefCell, collections::VecDeque, io::Write, net::TcpStream};

const TENANT: &str = "d71cfd4a-1111-4444-8000-111111111111";
const CLIENT: &str = "ef11ace3-2222-4444-8000-222222222222";
const SERVICES: [bool; 4] = [true, true, true, true];

fn registration() -> Registration {
    Registration::new(TENANT, CLIENT, SERVICES).unwrap()
}

#[test]
fn only_accept_enterprise_identifiers_and_explicit_services() {
    for id in [
        "common",
        "../other",
        "tenant?code=x",
        "https://other.invalid",
        "",
    ] {
        assert!(Registration::new(id, CLIENT, SERVICES).is_err());
        assert!(Registration::new(TENANT, id, SERVICES).is_err());
    }
    assert!(Registration::new(TENANT, CLIENT, [false; 4]).is_err());
    let r = Registration::new(TENANT, CLIENT, [false, true, false, false]).unwrap();
    assert_eq!(
        r.scope(),
        "openid offline_access User.Read Mail.ReadWrite Mail.Send"
    );
    assert_eq!(
        r.endpoint("token"),
        format!("https://login.microsoftonline.com/{TENANT}/oauth2/v2.0/token")
    );
}

#[test]
fn callback_requires_exact_origin_path_state_and_one_code() {
    for target in [
        "/?code=x",
        "/?state=wrong&code=x",
        "/x?state=s&code=x",
        "/?state=s&code=x&code=y",
        "/?state=s&state=s&code=x",
        "/?state=s&error=access_denied&code=x",
        "//host/?state=s&code=x",
    ] {
        assert!(callback(target, "s").is_err());
    }
    assert_eq!(callback("/?code=a%2Bb&state=s", "s").unwrap(), "a+b");
    assert_eq!(
        callback("/?error=access_denied&state=s", "s").unwrap_err(),
        DENIED
    );
}

struct Mock {
    replies: RefCell<VecDeque<serde_json::Value>>,
    challenge: RefCell<String>,
}

impl Mock {
    fn new() -> Self {
        Self {
            replies: RefCell::new(VecDeque::from([serde_json::json!({
                "token_type":"Bearer","access_token":"fake-access","refresh_token":"fake-refresh",
                "scope": registration().scope(),"expires_in":3600
            })])),
            challenge: RefCell::default(),
        }
    }
}

impl Transport for Mock {
    fn post(&self, url: &str, params: &[(&str, &str)]) -> Result<serde_json::Value> {
        let p: std::collections::HashMap<_, _> = params.iter().copied().collect();
        assert_eq!(p["client_id"], CLIENT);
        assert!(!p.contains_key("client_secret"));
        if p.get("grant_type") == Some(&"authorization_code") {
            assert!(url.ends_with("/token"));
            assert_eq!(p["code"], "fake-code");
            assert_eq!(challenge(p["code_verifier"]), *self.challenge.borrow());
        }
        Ok(self.replies.borrow_mut().pop_front().unwrap())
    }

    fn profile(&self, token: &str) -> Result<Profile> {
        assert_eq!(token, "fake-access");
        Ok(Profile {
            mail: "me@example.invalid".into(),
            upn: Some("work@example.invalid".into()),
        })
    }
}

#[test]
fn browser_round_trip_maps_graph_to_native_account() {
    let mock = Mock::new();
    let r = registration();
    let stop = AtomicBool::new(false);
    let grant = browser(&mock, &r, &stop, |link| {
        let url = Url::parse(link).unwrap();
        let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["scope"], r.scope());
        *mock.challenge.borrow_mut() = q["code_challenge"].clone();
        let port = Url::parse(&q["redirect_uri"]).unwrap().port().unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            stream,
            "GET /?state={}&code=fake-code HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n",
            q["state"]
        )
        .unwrap();
        Ok(())
    })
    .unwrap();
    let account = account(&mock, &r, grant).unwrap();
    assert_eq!(
        (
            account.provider,
            account.identity.as_str(),
            account.label.as_str()
        ),
        ("ms_graph", "me@example.invalid", "work@example.invalid")
    );
    assert_eq!(account.details["OAuth2ClientId"], CLIENT);
    assert!(account.details.values().all(|s| !s.contains("fake-")));
    for name in [
        "MailEnabled",
        "CalendarEnabled",
        "ContactsEnabled",
        "FilesEnabled",
    ] {
        assert_eq!(account.details[name], "true");
    }
    assert_eq!(
        account.credentials["refresh_token"].str(),
        Some("fake-refresh")
    );
    assert!(
        account.credentials["access_token_expires_at"]
            .get::<i64>()
            .unwrap()
            > glib::real_time()
    );
}

#[test]
fn partial_consent_cannot_enable_a_service_or_overwrite_a_previous_grant() {
    let mock = Mock::new();
    let mut response = mock.replies.borrow_mut().pop_front().unwrap();
    response["scope"] = "User.Read Mail.ReadWrite".into();
    let grant = Grant {
        response,
        redirect: "http://localhost".into(),
    };
    assert!(account(&mock, &registration(), grant).is_err());
}

#[test]
fn device_denial_and_cancel_stop_polling() {
    let mock = Mock::new();
    mock.replies.replace(VecDeque::from([serde_json::json!({"user_code":"TEST-1234","device_code":"fake","expires_in":600,"interval":1}),
        serde_json::json!({"error":"authorization_declined"})]));
    let stop = AtomicBool::new(false);
    let result = device(&mock, &registration(), &stop, |s| {
        assert!(s.contains("TEST-1234") && !s.contains("fake"))
    });
    assert_eq!(result.err(), Some(DENIED));
    stop.store(true, Ordering::Release);
    assert_eq!(
        browser(&mock, &registration(), &stop, |_| unreachable!()).err(),
        Some(CANCELLED)
    );
}

#[test]
fn code_flow_respects_granted_services_and_short_lived_tokens() {
    let mock = Mock::new();
    let reg = Registration::new(TENANT, CLIENT, [true, false, true, false]).unwrap();
    let mut response = mock.replies.borrow_mut().pop_front().unwrap();
    response["scope"] = "user.read files.readwrite calendars.readwrite".into();
    let grant = Grant {
        response: response.clone(),
        redirect: "http://localhost/".into(),
    };
    let account_data = account(&mock, &reg, grant).unwrap();
    for (name, enabled) in [
        ("FilesEnabled", "true"),
        ("MailEnabled", "false"),
        ("CalendarEnabled", "true"),
        ("ContactsEnabled", "false"),
    ] {
        assert_eq!(account_data.details[name], enabled);
    }
    response["refresh_token"] = Value::Null;
    assert!(
        account(
            &mock,
            &reg,
            Grant {
                response,
                redirect: String::new()
            }
        )
        .is_err()
    );
}

#[test]
fn policy_rejections_do_not_reveal_response_contents() {
    assert_eq!(
        oauth_error("access_denied", "AADSTS90094: org secret"),
        APPROVAL
    );
    assert_eq!(
        oauth_error("access_denied", "AADSTS65004: user declined"),
        DENIED
    );
    assert!(!oauth_error("access_denied", "AADSTS53003: org secret").contains("secret"));
}
