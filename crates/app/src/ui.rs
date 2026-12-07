//! Embedded front-end assets.

pub const INDEX_HTML: &str = include_str!("../../../ui/index.html");
pub const APP_CSS: &str = include_str!("../../../ui/app.css");
pub const APP_JS: &str = include_str!("../../../ui/app.js");

/// Inject the session token so the page can call the API without reading the
/// query string.
pub fn index_with_token(token: &str) -> String {
    let bootstrap = format!(
        "<script>window.__FLIPA_TOKEN__=\"{token}\";</script>"
    );
    if let Some(pos) = INDEX_HTML.find("</head>") {
        let mut html = String::with_capacity(INDEX_HTML.len() + bootstrap.len());
        html.push_str(&INDEX_HTML[..pos]);
        html.push_str(&bootstrap);
        html.push_str(&INDEX_HTML[pos..]);
        html
    } else {
        INDEX_HTML.to_string()
    }
}
