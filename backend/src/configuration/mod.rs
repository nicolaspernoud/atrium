use crate::{
    apps::App,
    appstate::{ConfigMap, ConfigState},
    auth::User,
    davs::model::Dav,
    errors::Error,
    oauth2::{RolesMap, openid_configuration},
    utils::{is_default, option_string_trim, string_trim},
};
use hyper::StatusCode;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::{collections::HashMap, sync::Arc};

mod host_type;

pub(crate) use host_type::trim_host;
pub use host_type::{HostType, Service};
use host_type::{app_to_host_type, filter_services, resolve_alias};

fn http_port() -> u16 {
    8080
}

fn hostname() -> String {
    "atrium.io".to_owned()
}

#[derive(Deserialize, Serialize, Debug, Default, PartialEq, Eq, Clone)]
pub struct OnlyOfficeConfig {
    #[serde(default, skip_serializing_if = "is_default")]
    pub title: Option<String>,
    pub server: String,
    pub jwt_secret: String,
}

#[derive(Deserialize, Serialize, Debug, Default, PartialEq, Eq, Clone)]
pub struct OpenIdConfig {
    pub client_id: String,
    pub client_secret: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub auth_url: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub token_url: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub userinfo_url: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub openid_configuration_url: Option<String>,
    #[serde(default)]
    pub roles_map: RolesMap,
    #[serde(default = "crate::oauth2::default_scopes")]
    #[serde(skip_serializing_if = "crate::oauth2::is_default_scopes")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub insecure_skip_verify: bool,
}

#[derive(Deserialize, Serialize, Debug, Default, PartialEq, Eq, Clone)]
pub enum TlsMode {
    #[default]
    No,
    BehindProxy,
    Auto,
    #[cfg(feature = "self_signed")]
    SelfSigned,
}

impl TlsMode {
    pub fn is_secure(&self) -> bool {
        match self {
            TlsMode::No => false,
            TlsMode::BehindProxy | TlsMode::Auto => true,
            #[cfg(feature = "self_signed")]
            TlsMode::SelfSigned => true,
        }
    }
}

#[derive(Deserialize, Serialize, Debug, PartialEq, Eq, Clone)]
pub struct JailConfig {
    #[serde(default, skip_serializing_if = "is_default")]
    pub enabled: bool,
    #[serde(default = "default_max_retry")]
    pub max_retry: u32,
    #[serde(default = "default_find_time")]
    pub find_time: u64, // seconds
    #[serde(default = "default_ban_time")]
    pub ban_time: u64, // days
    #[serde(
        default,
        skip_serializing_if = "is_default",
        deserialize_with = "deserialize_whitelist"
    )]
    pub whitelist: Vec<ipnet::IpNet>,
}

fn default_max_retry() -> u32 {
    3
}
fn default_find_time() -> u64 {
    60
}
fn default_ban_time() -> u64 {
    30
}

impl Default for JailConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_retry: default_max_retry(),
            find_time: default_find_time(),
            ban_time: default_ban_time(),
            whitelist: Vec::new(),
        }
    }
}

#[derive(Deserialize, Serialize, Debug, Default, PartialEq, Eq, Clone)]
pub struct Config {
    #[serde(default = "hostname", deserialize_with = "string_trim")]
    pub hostname: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub domain: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub debug_mode: bool,
    #[serde(default, skip_serializing_if = "is_default")]
    pub single_proxy: bool,
    #[serde(default = "http_port")]
    pub http_port: u16,
    #[serde(default)]
    pub tls_mode: TlsMode,
    #[serde(
        default,
        skip_serializing_if = "is_default",
        deserialize_with = "string_trim"
    )]
    pub letsencrypt_email: String,
    #[serde(
        default,
        skip_serializing_if = "is_default",
        deserialize_with = "option_string_trim"
    )]
    pub cookie_key: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub log_to_file: bool,
    #[serde(default, skip_serializing_if = "is_default")]
    pub session_duration_days: Option<i64>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub onlyoffice_config: Option<OnlyOfficeConfig>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub openid_config: Option<OpenIdConfig>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub jail: JailConfig,
    #[serde(default, skip_serializing_if = "is_default")]
    pub apps: Vec<App>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub davs: Vec<Dav>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub users: Vec<User>,
}

impl Config {
    pub async fn from_file(filepath: &str) -> Result<Self, Error> {
        let data = tokio::fs::read_to_string(filepath).await?;
        let config = serde_saphyr::from_str::<Config>(&data)?;
        Ok(config)
    }

    pub async fn to_file(&self, filepath: &str) -> Result<(), Error> {
        let contents = serde_saphyr::to_string::<Config>(self)?;
        tokio::fs::write(filepath, contents).await?;
        Ok(())
    }

    pub async fn to_file_or_internal_server_error(
        mut self,
        filepath: &str,
    ) -> Result<(), (StatusCode, &'static str)> {
        self.apps.sort_by_key(|a| a.id);
        self.davs.sort_by_key(|a| a.id);
        self.to_file(filepath).await.map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "could not save configuration",
            )
        })?;
        Ok(())
    }

    pub fn scheme(&self) -> &str {
        if self.tls_mode.is_secure() {
            "https"
        } else {
            "http"
        }
    }

    pub fn full_domain(&self) -> String {
        if self.tls_mode == TlsMode::No {
            format!("{}://{}:{}", self.scheme(), self.domain, self.http_port)
        } else {
            format!("{}://{}", self.scheme(), self.domain)
        }
    }

    pub fn domains(&self) -> Vec<String> {
        let mut domains = vec![self.hostname.clone()];
        if !self.single_proxy {
            domains.extend(
                filter_services(&self.apps, &self.hostname, &self.domain).flat_map(|app| {
                    let host = trim_host(&app.host);
                    std::iter::once(format!("{}.{}", host, self.hostname)).chain(
                        app.alias
                            .as_deref()
                            .unwrap_or(&[])
                            .iter()
                            .map(move |alias| resolve_alias(alias, &host, &self.hostname)),
                    )
                }),
            );
            domains.extend(
                filter_services(&self.davs, &self.hostname, &self.domain)
                    .map(|dav| format!("{}.{}", trim_host(&dav.host), self.hostname)),
            );
        }
        domains
    }
}

pub async fn load_config(config_file: &str) -> Result<(ConfigState, ConfigMap), Error> {
    let _lock = crate::appstate::CONFIG_FILE_LOCK.lock().await;
    let mut config = Config::from_file(config_file).await?;
    // if the cookie encryption key is not present, generate it and store it
    if config.cookie_key.is_none() {
        config.cookie_key = Some(crate::utils::random_string(64));
        config.to_file(config_file).await?;
    }
    // Allow overriding the hostname with env variable
    if let Ok(h) = std::env::var("MAIN_HOSTNAME") {
        config.hostname = h;
    }
    if is_default(&config.domain) {
        config.domain = config.hostname.clone();
    };
    let port = (!config.tls_mode.is_secure()).then_some(config.http_port);
    // If OpenID configuration url is set, override the auth, token and userinfo urls with the one gotten from the configuration url
    openid_configuration(&mut config.openid_config).await;
    let mut hashmap: HashMap<String, HostType> =
        filter_services(&config.apps, &config.hostname, &config.domain)
            .map(|app| {
                (
                    format!("{}.{}", trim_host(&app.host), config.hostname),
                    app_to_host_type(app, port),
                )
            })
            .chain(
                filter_services(&config.davs, &config.hostname, &config.domain).map(|dav| {
                    let mut dav = dav.clone();
                    dav.compute_key();
                    (
                        format!("{}.{}", trim_host(&dav.host), config.hostname),
                        HostType::Dav(dav),
                    )
                }),
            )
            .collect();
    // If atrium is in single proxy mode, insert an app matching on the main hostname
    if config.single_proxy {
        hashmap.insert(
            config.hostname.clone(),
            app_to_host_type(
                config
                    .apps
                    .first()
                    .ok_or(Error("configuration must have at least an app"))?,
                port,
            ),
        );
    }
    // Insert apps aliases
    for app in filter_services(&config.apps, &config.hostname, &config.domain) {
        let host = trim_host(&app.host);
        for alias in app.alias.as_deref().unwrap_or(&[]) {
            hashmap.insert(
                resolve_alias(alias, &host, &config.hostname),
                app_to_host_type(app, port),
            );
        }
    }
    Ok((Arc::new(config), Arc::new(hashmap)))
}

pub async fn config_or_error(config_file: &str) -> Result<Config, (StatusCode, &'static str)> {
    let config = Config::from_file(config_file).await.map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "could not read config file",
        )
    })?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::{
        apps::App,
        auth::User,
        configuration::{Config, TlsMode},
        davs::model::Dav,
    };

    #[tokio::test]
    async fn test_config_to_file_and_back() {
        // Arrange

        let apps = vec![
            App {
                id: 1,
                name: "App 1".to_owned(),
                icon: "web_asset".to_owned(),
                color: 4292030255,
                is_proxy: true,
                host: "app1".to_owned(),
                target: "192.168.1.8".to_owned(),
                secured: true,
                login: "admin".to_owned(),
                password: "ff54fds6f".to_owned(),
                openpath: "".to_owned(),
                roles: vec!["ADMINS".to_owned(), "USERS".to_owned()],
                ..Default::default()
            },
            App {
                id: 2,
                name: "App 2".to_owned(),
                icon: "web_asset".to_owned(),
                color: 4292030255,
                is_proxy: false,
                host: "app2".to_owned(),
                target: "localhost:8081".to_owned(),
                secured: true,
                login: "admin".to_owned(),
                password: "ff54fds6f".to_owned(),
                openpath: "/javascript_simple.html".to_owned(),
                roles: vec!["ADMINS".to_owned()],
                ..Default::default()
            },
        ];

        let davs = vec![
            Dav {
                id: 1,
                host: "files1".to_owned(),
                directory: "/data/file1".to_owned(),
                writable: true,
                name: "Files 1".to_owned(),
                icon: "folder".to_owned(),
                color: 4292030255,
                secured: true,
                allow_symlinks: false,
                roles: vec!["ADMINS".to_owned(), "USERS".to_owned()],
                passphrase: Some("ABCD123".to_owned()),
                key: None,
            },
            Dav {
                id: 2,
                host: "files2".to_owned(),
                directory: "/data/file2".to_owned(),
                writable: true,
                name: "Files 2".to_owned(),
                icon: "folder".to_owned(),
                color: 4292030255,
                secured: true,
                allow_symlinks: true,
                roles: vec!["USERS".to_owned()],
                passphrase: None,
                key: None,
            },
        ];

        let users = vec![
            User {
                login: "admin".to_owned(),
                password: "password".to_owned(),
                roles: vec!["ADMINS".to_owned()],
                info: None,
            },
            User {
                login: "user".to_owned(),
                password: "password".to_owned(),
                roles: vec!["USERS".to_owned()],
                info: None,
            },
        ];

        let config = Config {
            hostname: "atrium.io".to_owned(),
            domain: "".to_owned(),
            debug_mode: false,
            http_port: 8080,
            tls_mode: TlsMode::No,
            letsencrypt_email: "foo@bar.com".to_owned(),
            cookie_key: None,
            log_to_file: false,
            jail: Default::default(),
            apps,
            davs,
            users,
            session_duration_days: None,
            onlyoffice_config: None,
            openid_config: None,
            single_proxy: false,
        };

        // Act
        let filepath = "config_test.yaml";
        config.to_file(filepath).await.unwrap();
        let new_config = Config::from_file(filepath).await.unwrap();

        // Assert
        assert_eq!(new_config, config);

        // Tidy
        fs::remove_file(filepath).unwrap();
    }

    #[test]
    fn test_resolve_alias() {
        use super::resolve_alias;

        // Plain string alias
        assert_eq!(
            resolve_alias("alias", "app1", "atrium.io"),
            "alias.atrium.io"
        );

        // Explicit dot (subdomain.host)
        assert_eq!(
            resolve_alias("subdomain.host", "app1", "atrium.io"),
            "subdomain.host.atrium.io"
        );

        // Implicit dot (subdomain.)
        assert_eq!(
            resolve_alias("subdomain.", "app1", "atrium.io"),
            "subdomain.app1.atrium.io"
        );
    }

    #[test]
    fn test_config_domains() {
        let apps = vec![App {
            id: 1,
            name: "App 1".to_owned(),
            host: "app1".to_owned(),
            alias: Some(vec![
                "alias1".to_owned(),
                "subdomain.host".to_owned(),
                "subdomain2.".to_owned(),
            ]),
            ..Default::default()
        }];

        let davs = vec![Dav {
            id: 1,
            host: "files1".to_owned(),
            directory: "/data/file1".to_owned(),
            writable: true,
            name: "Files 1".to_owned(),
            icon: "folder".to_owned(),
            color: 4292030255,
            secured: true,
            allow_symlinks: false,
            roles: vec![],
            passphrase: None,
            key: None,
        }];

        let config = Config {
            hostname: "atrium.io".to_owned(),
            domain: "atrium.io".to_owned(),
            apps,
            davs,
            ..Default::default()
        };

        let domains = config.domains();
        assert_eq!(
            domains,
            vec![
                "atrium.io",
                "app1.atrium.io",
                "alias1.atrium.io",
                "subdomain.host.atrium.io",
                "subdomain2.app1.atrium.io",
                "files1.atrium.io"
            ]
        );
    }
}

#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(untagged)]
enum IpOrNet {
    Net(ipnet::IpNet),
    Ip(IpAddr),
}

impl From<IpOrNet> for ipnet::IpNet {
    fn from(val: IpOrNet) -> Self {
        match val {
            IpOrNet::Net(net) => net,
            IpOrNet::Ip(ip) => ipnet::IpNet::from(ip),
        }
    }
}

fn deserialize_whitelist<'de, D>(deserializer: D) -> Result<Vec<ipnet::IpNet>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let vec = Vec::<IpOrNet>::deserialize(deserializer)?;
    Ok(vec.into_iter().map(ipnet::IpNet::from).collect())
}
