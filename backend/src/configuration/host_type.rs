use crate::{
    apps::{App, AppWithUri},
    appstate::ConfigMap,
    davs::model::Dav,
    extract,
};
use axum::extract::{FromRef, FromRequestParts, OptionalFromRequestParts};
use http::request::Parts;
use hyper::StatusCode;
use std::convert::Infallible;

pub trait Service {
    fn host(&self) -> &str;
}

impl Service for App {
    fn host(&self) -> &str {
        &self.host
    }
}

impl Service for Dav {
    fn host(&self) -> &str {
        &self.host
    }
}

pub(super) fn filter_services<'a, T: Service + 'a>(
    services: &'a [T],
    hostname: &'a str,
    domain: &'a str,
) -> impl Iterator<Item = &'a T> {
    services.iter().filter(move |s| {
        if hostname == domain {
            // If domain == hostname, we keep all the apps that do not contain another hostname
            !s.host().contains(hostname)
        } else {
            // else we keep only the apps that DO contain another hostname (a subdomain)
            s.host().contains(hostname)
        }
    })
}

pub(crate) fn trim_host(host: &str) -> String {
    host.split_once('.').unwrap_or((host, "")).0.to_owned()
}

pub(crate) fn resolve_alias(alias: &str, host: &str, hostname: &str) -> String {
    if let Some(prefix) = alias.strip_suffix('.') {
        format!("{}.{}.{}", prefix, host, hostname)
    } else {
        format!("{}.{}", alias, hostname)
    }
}

pub(super) fn app_to_host_type(app: &App, port: Option<u16>) -> HostType {
    if app.is_proxy {
        let app_with_uri = match AppWithUri::try_from_app(app.clone(), port) {
            Ok(a) => a,
            Err(e) => {
                tracing::error!("Failed to parse app target for {}: {:?}", app.name, e);
                // Return a static app as a fallback to avoid panics
                return HostType::StaticApp(app.clone());
            }
        };
        if app.insecure_skip_verify {
            return HostType::SkipVerifyReverseApp(Box::new(app_with_uri));
        }
        HostType::ReverseApp(Box::new(app_with_uri))
    } else {
        HostType::StaticApp(app.clone())
    }
}

#[derive(PartialEq, Eq, Debug, Clone)]
pub enum HostType {
    StaticApp(App),
    ReverseApp(Box<AppWithUri>),
    SkipVerifyReverseApp(Box<AppWithUri>),
    Dav(Dav),
}

impl HostType {
    pub fn host(&self) -> &str {
        match self {
            HostType::SkipVerifyReverseApp(app) | HostType::ReverseApp(app) => &app.inner.host,
            HostType::Dav(dav) => &dav.host,
            HostType::StaticApp(app) => &app.host,
        }
    }

    pub fn roles(&self) -> &[String] {
        match self {
            HostType::ReverseApp(app) | HostType::SkipVerifyReverseApp(app) => &app.inner.roles,
            HostType::Dav(dav) => &dav.roles,
            HostType::StaticApp(app) => &app.roles,
        }
    }

    pub fn secured(&self) -> bool {
        match self {
            HostType::ReverseApp(app) | HostType::SkipVerifyReverseApp(app) => app.inner.secured,
            HostType::Dav(dav) => dav.secured,
            HostType::StaticApp(app) => app.secured,
        }
    }

    pub fn inject_security_headers(&self) -> bool {
        match self {
            HostType::SkipVerifyReverseApp(app) | HostType::ReverseApp(app) => {
                app.inner.inject_security_headers
            }
            HostType::Dav(_dav) => true,
            HostType::StaticApp(app) => app.inject_security_headers,
        }
    }
}

impl<S> FromRequestParts<S> for HostType
where
    S: Send + Sync,
    ConfigMap: FromRef<S>,
{
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let configmap = ConfigMap::from_ref(state);

        let host = <extract::Host as FromRequestParts<S>>::from_request_parts(parts, state)
            .await
            .map_err(|_| StatusCode::NOT_FOUND)?;

        // Work out where to target to
        let target = configmap
            .get(host.hostname())
            .ok_or(StatusCode::NOT_FOUND)?
            .clone();

        Ok(target)
    }
}

impl<S> OptionalFromRequestParts<S> for HostType
where
    S: Send + Sync,
    ConfigMap: FromRef<S>,
{
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &S,
    ) -> Result<Option<Self>, Self::Rejection> {
        Ok(
            <HostType as FromRequestParts<S>>::from_request_parts(parts, state)
                .await
                .ok(),
        )
    }
}
