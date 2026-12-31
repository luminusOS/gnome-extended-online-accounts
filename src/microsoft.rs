use crate::goa::{Account, Manager, Result};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use glib::prelude::*;
use reqwest::blocking::{Client, Response};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use url::Url;
use zeroize::Zeroizing;

const INVALID: &str = "Resposta inválida da Microsoft. Inicie outra tentativa.";
const INVALID_CALLBACK: &str = "Resposta de login não reconhecida.";
const EXPIRED: &str = "O tempo para entrar expirou. Inicie outra tentativa.";
const DENIED: &str = "Acesso recusado. Os serviços e as contas existentes foram preservados.";
const CANCELLED: &str = "Login cancelado.";
const NETWORK: &str = "Falha de conexão com a Microsoft. Verifique a rede e tente novamente.";
const APPROVAL: &str = "Aprovação necessária. Solicite acesso ao aplicativo e aos serviços selecionados no Microsoft Entra.";
const SERVICES: [(&str, &str); 4] = [
    ("FilesEnabled", "Files.ReadWrite"),
    ("MailEnabled", "Mail.ReadWrite Mail.Send"),
    ("CalendarEnabled", "Calendars.ReadWrite"),
    ("ContactsEnabled", "Contacts.ReadWrite"),
];

pub struct Registration {
    tenant: String,
    client: String,
    services: [bool; 4],
}

impl Registration {
    pub fn new(tenant: &str, client: &str, services: [bool; 4]) -> Result<Self> {
        fn guid(input: &str) -> bool {
            input.len() == 36
                && input.bytes().enumerate().all(|(i, b)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }
                })
                && input.bytes().any(|b| !matches!(b, b'0' | b'-'))
        }
        if !guid(tenant.trim()) || !guid(client.trim()) {
            return Err(
                "Use os dois IDs do Microsoft Entra no formato 00000000-0000-0000-0000-000000000000.",
            );
        }
        if !services.contains(&true) {
            return Err("Escolha pelo menos um serviço.");
        }
        Ok(Self {
            tenant: tenant.trim().to_ascii_lowercase(),
            client: client.trim().to_ascii_lowercase(),
            services,
        })
    }

    fn endpoint(&self, path: &str) -> String {
        format!(
            "https://login.microsoftonline.com/{}/oauth2/v2.0/{path}",
            self.tenant
        )
    }

    fn scope(&self) -> String {
        let mut scope = String::from("openid offline_access User.Read");
        for ((_, permission), selected) in SERVICES.iter().zip(self.services) {
            if selected {
                scope.push(' ');
                scope.push_str(permission);
            }
        }
        scope
    }
}

trait Transport {
    fn post(&self, url: &str, params: &[(&str, &str)]) -> Result<Value>;
    fn profile(&self, token: &str) -> Result<Profile>;
}

#[derive(Deserialize)]
struct Profile {
    mail: String,
    #[serde(rename = "userPrincipalName")]
    upn: Option<String>,
}

struct Http(Client);

fn read_response(response: Response) -> Result<Value> {
    let mut data = Zeroizing::new(Vec::new());
    response
        .take(256 * 1024)
        .read_to_end(&mut data)
        .map_err(|_| NETWORK)?;
    serde_json::from_slice(&data).map_err(|_| INVALID)
}

impl Transport for Http {
    fn post(&self, url: &str, params: &[(&str, &str)]) -> Result<Value> {
        let response = self.0.post(url).form(params).send().map_err(|_| NETWORK)?;
        let status = response.status();
        if status.is_server_error() || status.is_redirection() {
            return Err(NETWORK);
        }
        let json = read_response(response)?;
        if !status.is_success() && json.get("error").is_none() {
            return Err(INVALID);
        }
        Ok(json)
    }

    fn profile(&self, token: &str) -> Result<Profile> {
        let response = self
            .0
            .get("https://graph.microsoft.com/v1.0/me?$select=mail,userPrincipalName")
            .bearer_auth(token)
            .send()
            .map_err(|_| NETWORK)?;
        if !response.status().is_success() {
            return Err(
                "O Microsoft Graph não confirmou a identidade. Verifique a permissão User.Read.",
            );
        }
        serde_json::from_value(read_response(response)?)
            .map_err(|_| "O GNOME requer uma conta com endereço de e-mail no Microsoft Graph.")
    }
}

fn oauth_error(error: &str, description: &str) -> &'static str {
    if ["AADSTS65001", "AADSTS90094", "AADSTS90095"]
        .iter()
        .any(|s| description.contains(s))
    {
        return APPROVAL;
    }
    if description.contains("AADSTS53003") {
        return "A política de acesso da organização bloqueou este login.";
    }
    if description.contains("AADSTS50011") {
        return "Confira o endereço de retorno para desktop no Microsoft Entra.";
    }
    match error {
        "access_denied" | "authorization_declined" => DENIED,
        "expired_token" | "code_expired" => EXPIRED,
        "consent_required" | "interaction_required" => APPROVAL,
        "invalid_client" | "unauthorized_client" => {
            "Verifique se o registro permite este fluxo de aplicativo público."
        }
        "invalid_scope" => "O registro não reconhece as permissões solicitadas.",
        _ => INVALID,
    }
}

fn check_response(json: &Value) -> Result<()> {
    if let Some(error) = json["error"].as_str() {
        return Err(oauth_error(
            error,
            json["error_description"].as_str().unwrap_or_default(),
        ));
    }
    Ok(())
}

fn check_stop(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        Err(CANCELLED)
    } else {
        Ok(())
    }
}

struct Grant {
    response: Value,
    redirect: String,
}

fn random_string() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| "O sistema não conseguiu iniciar uma sessão segura.")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn callback(target: &str, state: &str) -> Result<String> {
    let query = target.strip_prefix("/?").ok_or(INVALID_CALLBACK)?;
    let mut fields = HashMap::new();
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if fields.insert(name, value).is_some() {
            return Err(INVALID_CALLBACK);
        }
    }
    if fields.get("state").map(|s| s.as_ref()) != Some(state)
        || fields.contains_key("code") && fields.contains_key("error")
    {
        return Err(INVALID_CALLBACK);
    }
    if let Some(error) = fields.get("error") {
        return Err(oauth_error(
            error,
            fields
                .get("error_description")
                .map(|s| s.as_ref())
                .unwrap_or(""),
        ));
    }
    fields
        .remove("code")
        .filter(|s| !s.is_empty())
        .map(|s| s.into_owned())
        .ok_or(INVALID_CALLBACK)
}

fn receive(mut stream: TcpStream, port: u16, state: &str) -> Result<String> {
    let timeout = Some(Duration::from_millis(750));
    stream
        .set_read_timeout(timeout)
        .map_err(|_| INVALID_CALLBACK)?;
    stream
        .set_write_timeout(timeout)
        .map_err(|_| INVALID_CALLBACK)?;
    let mut input = BufReader::new((&stream).take(16384));
    let mut line = String::new();
    input.read_line(&mut line).map_err(|_| INVALID_CALLBACK)?;
    let target = line
        .strip_prefix("GET ")
        .and_then(|l| l.strip_suffix(" HTTP/1.1\r\n"))
        .ok_or(INVALID_CALLBACK)?;
    let mut host = None;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let mut header = String::new();
        if Instant::now() > deadline
            || input.read_line(&mut header).map_err(|_| INVALID_CALLBACK)? == 0
        {
            return Err(INVALID_CALLBACK);
        }
        if header == "\r\n" {
            break;
        }
        if let Some((k, v)) = header.split_once(':')
            && k.eq_ignore_ascii_case("Host")
            && host.replace(v.trim().to_string()).is_some()
        {
            return Err(INVALID_CALLBACK);
        }
    }
    if host != Some(format!("localhost:{port}")) {
        return Err(INVALID_CALLBACK);
    }
    let result = callback(target, state);
    let status = if result.is_ok() {
        "200 OK"
    } else {
        "400 Bad Request"
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'\r\nConnection: close\r\n\r\nVolte ao GNOME Extended Online Accounts para conferir o resultado."
    );
    result
}

fn browser(
    http: &impl Transport,
    reg: &Registration,
    stop: &AtomicBool,
    open: impl FnOnce(&str) -> Result<()>,
) -> Result<Grant> {
    check_stop(stop)?;
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|_| "Não foi possível abrir o retorno local.")?;
    listener.set_nonblocking(true).map_err(|_| NETWORK)?;
    let port = listener.local_addr().map_err(|_| NETWORK)?.port();
    let redirect = format!("http://localhost:{port}/");
    let verifier = Zeroizing::new(random_string()?);
    let state = random_string()?;
    let mut url = Url::parse(&reg.endpoint("authorize")).map_err(|_| INVALID)?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", reg.client.as_str()),
        ("redirect_uri", &redirect),
        ("response_type", "code"),
        ("response_mode", "query"),
        ("prompt", "select_account"),
        ("scope", &reg.scope()),
        ("state", &state),
        ("code_challenge", &challenge(&verifier)),
        ("code_challenge_method", "S256"),
    ]);
    open(url.as_str())?;
    let deadline = Instant::now() + Duration::from_secs(300);
    let code = loop {
        check_stop(stop)?;
        if Instant::now() >= deadline {
            return Err(EXPIRED);
        }
        match listener.accept() {
            Ok((stream, _)) => match receive(stream, port, &state) {
                Err(INVALID_CALLBACK) => continue,
                result => break Zeroizing::new(result?),
            },
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(75))
            }
            Err(_) => return Err(NETWORK),
        }
    };
    drop(listener);
    check_stop(stop)?;
    let response = http.post(
        &reg.endpoint("token"),
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("client_id", &reg.client),
            ("code_verifier", &verifier),
            ("redirect_uri", &redirect),
        ],
    )?;
    check_response(&response)?;
    Ok(Grant { response, redirect })
}

fn device(
    http: &impl Transport,
    reg: &Registration,
    stop: &AtomicBool,
    notify: impl FnOnce(String),
) -> Result<Grant> {
    check_stop(stop)?;
    let response = http.post(
        &reg.endpoint("devicecode"),
        &[("client_id", &reg.client), ("scope", &reg.scope())],
    )?;
    check_response(&response)?;
    let user = response["user_code"]
        .as_str()
        .filter(|s| {
            (4..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .ok_or(INVALID)?;
    let code = response["device_code"].as_str().ok_or(INVALID)?;
    let expires = response["expires_in"].as_u64().ok_or(INVALID)?.min(1800);
    let deadline = Instant::now() + Duration::from_secs(expires);
    let mut interval = response["interval"].as_u64().unwrap_or(5).clamp(1, 1800);
    notify(format!(
        "Acesse https://microsoft.com/devicelogin e digite {user}. Confira o nome do aplicativo antes de autorizar. Não compartilhe este código."
    ));
    loop {
        let next = Instant::now() + Duration::from_secs(interval);
        while Instant::now() < next {
            check_stop(stop)?;
            if Instant::now() >= deadline {
                return Err(EXPIRED);
            }
            thread::sleep(Duration::from_millis(100));
        }
        check_stop(stop)?;
        if Instant::now() >= deadline {
            return Err(EXPIRED);
        }
        let token = http.post(
            &reg.endpoint("token"),
            &[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", code),
                ("client_id", &reg.client),
            ],
        )?;
        match token["error"].as_str() {
            Some("authorization_pending") => continue,
            Some("slow_down") => {
                interval += 5;
                continue;
            }
            _ => check_response(&token)?,
        }
        return Ok(Grant {
            response: token,
            redirect: "http://localhost/".into(),
        });
    }
}

fn account(http: &impl Transport, r: &Registration, grant: Grant) -> Result<Account> {
    let token = grant.response;
    if !token["token_type"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("bearer"))
    {
        return Err(INVALID);
    }
    let granted = token["scope"].as_str().ok_or(INVALID)?;
    for required in r.scope().split_whitespace().skip(2) {
        if !granted.split_whitespace().any(|s| {
            s.strip_prefix("https://graph.microsoft.com/")
                .unwrap_or(s)
                .eq_ignore_ascii_case(required)
        }) {
            return Err(
                "Faltam permissões para os serviços selecionados. Confira o consentimento da organização.",
            );
        }
    }
    let access = token["access_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(INVALID)?;
    let refresh = token["refresh_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(INVALID)?;
    let secs = token["expires_in"]
        .as_i64()
        .filter(|n| (1..=172800).contains(n))
        .ok_or(INVALID)?;
    let expires = glib::real_time() + secs * 1_000_000;
    let profile = http.profile(access)?;
    if !valid_address(&profile.mail) {
        return Err("A conta precisa de um endereço de e-mail válido.");
    }
    let label = profile
        .upn
        .filter(|s| valid_address(s))
        .unwrap_or_else(|| profile.mail.clone());
    let mut details = HashMap::from([
        ("OAuth2ClientId".into(), r.client.clone()),
        ("OAuth2ClientSecret".into(), String::new()),
        ("OAuth2RedirectUri".into(), grant.redirect),
        ("OAuth2AuthorizationUri".into(), r.endpoint("authorize")),
        ("OAuth2TokenUri".into(), r.endpoint("token")),
    ]);
    for ((key, _), active) in SERVICES.iter().zip(r.services) {
        details.insert(key.to_string(), active.to_string());
    }
    Ok(Account {
        provider: "ms_graph",
        identity: profile.mail,
        label,
        details,
        credentials: HashMap::from([
            ("access_token".into(), access.to_variant()),
            ("refresh_token".into(), refresh.to_variant()),
            ("access_token_expires_at".into(), expires.to_variant()),
            // GOA 3.58 serializes this key again when rotating a refresh token.
            ("authorization_code".into(), "".to_variant()),
        ]),
    })
}

fn valid_address(address: &str) -> bool {
    address.split_once('@').is_some_and(|(user, domain)| {
        !user.is_empty()
            && !domain.is_empty()
            && !domain.contains('@')
            && !address.contains(['/', ':', '?', '%', '\\'])
            && !address.chars().any(|c| c.is_control() || c.is_whitespace())
    })
}

pub fn connect(
    reg: Registration,
    use_device: bool,
    reconnect: bool,
    stop: &AtomicBool,
    progress: async_channel::Sender<String>,
) -> Result<&'static str> {
    let goa = Manager::connect("ms_graph")?;
    let client = Http(
        Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| NETWORK)?,
    );
    let grant = if use_device {
        device(&client, &reg, stop, |text| {
            let _ = progress.send_blocking(text);
        })?
    } else {
        browser(&client, &reg, stop, |url| {
            gio::AppInfo::launch_default_for_uri(url, gio::AppLaunchContext::NONE)
                .map_err(|_| "Não foi possível abrir o navegador do sistema.")
        })?
    };
    check_stop(stop)?;
    let _ = progress.send_blocking("Confirmando a identidade no Microsoft Graph…".into());
    let saved = account(&client, &reg, grant)?;
    check_stop(stop)?;
    goa.save(saved, reconnect)?;
    Ok("Microsoft 365 conectado. Confira os serviços em Contas online.")
}

#[cfg(test)]
mod tests;
