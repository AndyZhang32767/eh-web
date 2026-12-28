//! Provider SDK, static Provider Registry (`ProviderManager`), and built-in site providers.
//!
//! Adding a new source site only requires:
//! 1. Implementing the [`Provider`] trait under `backend/src/providers/<site>/`
//! 2. Registering it in [`build_default_registry`]

pub mod capabilities;
pub mod eh;
pub mod hitomi;
pub mod jm;
pub mod nh;
pub mod registry;
pub mod traits;

pub use registry::ProviderManager;

/// Builds the default Provider Manager with all built-in providers statically registered.
pub fn build_default_registry() -> ProviderManager {
    let mut manager = ProviderManager::new();
    manager.register(eh::EhFamilyProvider::eh());
    manager.register(eh::EhFamilyProvider::ex());
    manager.register(nh::NhProvider);
    manager.register(jm::JmProvider);
    manager.register(hitomi::HitomiProvider);
    manager
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_registry_registers_all_five_sites_with_independent_identities() {
        let mgr = build_default_registry();
        assert_eq!(mgr.ids(), &["eh", "ex", "nh", "jm", "ht"]);

        // EH & EX must keep independent identities, themes, and auth requirements.
        let eh_meta = mgr.metadata("eh").unwrap();
        let ex_meta = mgr.metadata("ex").unwrap();
        assert_eq!(eh_meta.id, "eh");
        assert_eq!(ex_meta.id, "ex");
        assert_ne!(eh_meta.theme.default_theme, ex_meta.theme.default_theme);
        assert!(!mgr.capabilities("eh").unwrap().auth.required);
        assert!(mgr.capabilities("ex").unwrap().auth.required);

        // Link parser recognizes all five providers cleanly.
        let eh_link = mgr.parse_link("https://e-hentai.org/g/123456/abcdef0123/").unwrap();
        assert_eq!(eh_link.paste_key(), "eh-123456-abcdef0123");
        let ex_link = mgr.parse_link("https://exhentai.org/g/123456/ABCDEF0123/").unwrap();
        assert_eq!(ex_link.paste_key(), "ex-123456-abcdef0123");
        let nh_link = mgr.parse_link("https://nhentai.net/g/543210/").unwrap();
        assert_eq!(nh_link.paste_key(), "nh-543210");
        let jm_link = mgr.parse_link("https://18comic.vip/photo/422866").unwrap();
        assert_eq!(jm_link.paste_key(), "jm-422866-photo");
        let ht_link = mgr.parse_link("https://hitomi.la/doujinshi/sample-4017044.html").unwrap();
        assert_eq!(ht_link.paste_key(), "ht-4017044");
    }

    #[test]
    fn provider_enable_disable_and_weights_fallback_cleanly() {
        let mgr = build_default_registry();
        let cfg = json!({
            "providers": {
                "enabled": { "ht": false },
                "weights": { "eh": 1.5, "jm": 0.5 }
            }
        });
        assert!(mgr.is_enabled(&cfg, "eh"));
        assert!(!mgr.is_enabled(&cfg, "ht"));
        assert_eq!(mgr.enabled_ids(&cfg), vec!["eh", "ex", "nh", "jm"]);
        assert_eq!(mgr.search_weight(&cfg, "eh"), 1.5);
        assert_eq!(mgr.search_weight(&cfg, "jm"), 0.5);
        assert_eq!(mgr.search_weight(&cfg, "nh"), 1.0);
    }
}
