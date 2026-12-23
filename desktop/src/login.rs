use serde_json::{Value, json};
use std::{error::Error, io};
use tao::{
    dpi::LogicalSize,
    event_loop::EventLoopWindowTarget,
    platform::windows::{WindowBuilderExtWindows, WindowExtWindows},
    window::{Window, WindowBuilder},
};
use url::Url;
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows};

const LOGIN_URL: &str = "https://forums.e-hentai.org/index.php?act=Login&CODE=00";

pub struct LoginWindow {
    view: WebView,
    pub window: Window,
    _profile: tempfile::TempDir,
}

impl LoginWindow {
    pub fn open<T>(
        events: &EventLoopWindowTarget<T>,
        parent: &Window,
        proxy: &str,
        title: &str,
    ) -> Result<Self, Box<dyn Error>> {
        let browser_args = proxy_args(proxy)?;
        let profile = tempfile::Builder::new().prefix("eh-web-login-").tempdir()?;
        let mut context = WebContext::new(Some(profile.path().into()));
        let window = WindowBuilder::new()
            .with_owner_window(parent.hwnd())
            .with_title(title)
            .with_inner_size(LogicalSize::new(800.0, 680.0))
            .with_min_inner_size(LogicalSize::new(420.0, 360.0))
            .with_visible(false)
            .build(events)?;
        let view = WebViewBuilder::new_with_web_context(&mut context)
            .with_incognito(true)
            .with_general_autofill_enabled(false)
            .with_devtools(false)
            .with_additional_browser_args(browser_args)
            .with_navigation_handler(|raw| {
                Url::parse(&raw).is_ok_and(|url| {
                    url.scheme() == "https"
                        && matches!(url.host_str(), Some("forums.e-hentai.org" | "e-hentai.org"))
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url.port().is_none()
                })
            })
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_url(LOGIN_URL)
            .build(&window)?;
        window.set_visible(true);
        Ok(Self {
            view,
            window,
            _profile: profile,
        })
    }

    pub fn session(&self) -> wry::Result<Option<Value>> {
        let cookies = self.view.cookies_for_url(LOGIN_URL)?;
        let get = |name| {
            cookies
                .iter()
                .find(|cookie| cookie.name() == name)
                .map(|cookie| cookie.value())
        };
        Ok(login_session(get("ipb_member_id"), get("ipb_pass_hash")))
    }
}

fn login_session(member: Option<&str>, hash: Option<&str>) -> Option<Value> {
    let member =
        member.filter(|value| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))?;
    let hash = hash.filter(|value| {
        !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })?;
    Some(json!({"ipb_member_id":member,"ipb_pass_hash":hash}))
}

fn proxy_args(raw: &str) -> io::Result<String> {
    if raw.is_empty() {
        return Ok("--no-proxy-server".into());
    }
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "代理设置无效。请在「网络与站点」检查代理地址。",
        )
    };
    let url = Url::parse(raw).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(format!(
        "--proxy-server={}",
        url.origin().ascii_serialization()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_saved_proxy_scheme_or_direct_connection() {
        assert_eq!(proxy_args("").unwrap(), "--no-proxy-server");
        assert_eq!(
            proxy_args("http://127.0.0.1:10808/").unwrap(),
            "--proxy-server=http://127.0.0.1:10808"
        );
        assert_eq!(
            proxy_args("https://proxy.example:9443").unwrap(),
            "--proxy-server=https://proxy.example:9443"
        );
        assert!(proxy_args("http://proxy.example/path").is_err());
        assert!(proxy_args("http://name@proxy.example").is_err());
    }

    #[test]
    fn waits_for_both_login_cookies() {
        assert!(login_session(Some("1234"), None).is_none());
        assert!(login_session(None, Some("abcd")).is_none());
        assert!(login_session(Some("1234"), Some("")).is_none());
        assert_eq!(
            login_session(Some("1234"), Some("abcd")).unwrap(),
            json!({"ipb_member_id":"1234","ipb_pass_hash":"abcd"})
        );
    }
}
