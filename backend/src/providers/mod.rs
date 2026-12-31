//! Provider SDK, thread-safe Provider Registry (`ProviderManager`), and built-in core providers.
//!
//! Only E-Hentai (`eh`) and ExHentai (`ex`) are statically built into the core executable.
//! Additional source sites (Nhentai, 18comic/JM, Hitomi.la, etc.) are loaded dynamically
//! at runtime from the plugin directory (`%LOCALAPPDATA%\Eh-web\plugin`).

pub mod capabilities;
pub mod eh;
pub mod registry;
pub mod traits;

pub use registry::ProviderManager;

/// Builds the default Provider Manager with built-in core providers (`eh`, `ex`).
/// Installed runtime plugins are discovered and registered dynamically by `PluginManager`.
pub fn build_default_registry() -> ProviderManager {
    let manager = ProviderManager::new();
    manager.register(eh::EhFamilyProvider::eh());
    manager.register(eh::EhFamilyProvider::ex());
    manager
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_registry_registers_core_eh_and_ex_with_independent_identities() {
        let mgr = build_default_registry();
        assert_eq!(mgr.ids(), vec!["eh".to_owned(), "ex".to_owned()]);

        let eh_meta = mgr.metadata("eh").unwrap();
        let ex_meta = mgr.metadata("ex").unwrap();
        assert_eq!(eh_meta.id, "eh");
        assert_eq!(ex_meta.id, "ex");
        assert_ne!(eh_meta.theme.default_theme, ex_meta.theme.default_theme);
        assert!(!mgr.capabilities("eh").unwrap().auth.required);
        assert!(mgr.capabilities("ex").unwrap().auth.required);

        let eh_link = mgr.parse_link("https://e-hentai.org/g/123456/abcdef0123/").unwrap();
        assert_eq!(eh_link.paste_key(), "eh-123456-abcdef0123");
        let ex_link = mgr.parse_link("https://exhentai.org/g/123456/ABCDEF0123/").unwrap();
        assert_eq!(ex_link.paste_key(), "ex-123456-abcdef0123");
    }

    #[test]
    fn provider_enable_disable_and_weights_fallback_cleanly() {
        let mgr = build_default_registry();
        let cfg = json!({
            "providers": {
                "enabled": { "ex": false },
                "weights": { "eh": 1.5 }
            }
        });
        assert!(mgr.is_enabled(&cfg, "eh"));
        assert!(!mgr.is_enabled(&cfg, "ex"));
        assert_eq!(mgr.enabled_ids(&cfg), vec!["eh".to_owned()]);
        assert_eq!(mgr.search_weight(&cfg, "eh"), 1.5);
        assert_eq!(mgr.search_weight(&cfg, "ex"), 1.0);
    }
}
