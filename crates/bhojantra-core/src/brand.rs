//! Single source of truth for Campus wali coffee / BHOJANTRA product identity,
//! reverse-DNS bundle identifiers, Agrigence attribution, support email, and
//! platform metadata.

pub const APP_NAME: &str = "BHOJANTRA";
pub const OUTLET_APP_NAME: &str = "Campus wali coffee";
pub const APP_DISPLAY_BRAND: &str = "Bhojanantra app by Agrigence";
pub const COMPANY_NAME: &str = "Agrigence";
pub const SUPPORT_EMAIL: &str = "info@agrigence.in";
pub const APP_TAGLINE: &str = "Bhojanantra app by Agrigence";
pub const APP_WORKSPACE_SUBTITLE: &str = "Bhojanantra app by Agrigence";
pub const APP_SLUG: &str = "bhojantra";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const COPYRIGHT_NOTICE: &str =
    "Campus wali coffee · Bhojanantra app by Agrigence · © 2026 Agrigence";

pub const BUNDLE_ID_MACOS: &str = "restr.agrigence.in";
pub const APP_ID_ANDROID: &str = "restr.agrigence.in";
pub const WIN_ASSEMBLY_IDENTITY: &str = "restr.agrigence.in";

pub const DEFAULT_DOMAIN: &str = "bhojantra.local";
pub const DEFAULT_OWNER_EMAIL: &str = "info@agrigence.in";
pub const DEFAULT_NOREPLY_EMAIL: &str = "info@agrigence.in";
pub const EXPORT_DIR_NAME: &str = "bhojantra_exports";
pub const MESSAGING_GATEWAY_LABEL: &str = "Bhojanantra Messaging Gateway";
pub const RECEIPT_FOOTER: &str =
    "Campus wali coffee · Bhojanantra app by Agrigence";
pub const ENV_PREFIX: &str = "BHOJANTRA_";
