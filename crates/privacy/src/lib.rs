use std::collections::BTreeSet;
use std::fmt::{Display, Formatter};

use sha2::{Digest, Sha256};
use thiserror::Error;

pub const PRIVACY_POLICY_NAMESPACE: &str = "supernova-privacy/v1";

#[derive(Clone, PartialEq, Eq)]
pub struct PrivacyContext {
    application_id: String,
    window_id: String,
    title: Option<String>,
    secure_input_active: bool,
    lock_screen_active: bool,
    system_authorization_active: bool,
    protected_content_active: bool,
    privacy_known: bool,
}

impl std::fmt::Debug for PrivacyContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PrivacyContext")
            .field("application_id", &self.application_id)
            .field("window_id", &self.window_id)
            .field("has_title", &self.title.is_some())
            .field("secure_input_active", &self.secure_input_active)
            .field("lock_screen_active", &self.lock_screen_active)
            .field(
                "system_authorization_active",
                &self.system_authorization_active,
            )
            .field("protected_content_active", &self.protected_content_active)
            .field("privacy_known", &self.privacy_known)
            .finish()
    }
}

impl PrivacyContext {
    /// Creates a fail-closed context until platform inspection succeeds.
    pub fn unknown(application_id: impl Into<String>, window_id: impl Into<String>) -> Self {
        Self {
            application_id: application_id.into(),
            window_id: window_id.into(),
            title: None,
            secure_input_active: false,
            lock_screen_active: false,
            system_authorization_active: false,
            protected_content_active: false,
            privacy_known: false,
        }
    }

    /// Creates a context after the platform adapter completed all required
    /// privacy checks for the current observation.
    pub fn observed(application_id: impl Into<String>, window_id: impl Into<String>) -> Self {
        Self {
            privacy_known: true,
            ..Self::unknown(application_id, window_id)
        }
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn with_secure_input_active(mut self, active: bool) -> Self {
        self.secure_input_active = active;
        self
    }

    pub fn with_lock_screen_active(mut self, active: bool) -> Self {
        self.lock_screen_active = active;
        self
    }

    pub fn with_system_authorization_active(mut self, active: bool) -> Self {
        self.system_authorization_active = active;
        self
    }

    pub fn with_protected_content_active(mut self, active: bool) -> Self {
        self.protected_content_active = active;
        self
    }

    pub fn application_id(&self) -> &str {
        &self.application_id
    }

    pub fn window_id(&self) -> &str {
        &self.window_id
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn privacy_known(&self) -> bool {
        self.privacy_known
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrivacyPauseReason {
    SecureInput,
    UnknownPrivacy,
    SensitiveApplication,
    SensitiveTitle,
    PrivateWindow,
    ExcludedApplication,
    ExcludedWindow,
    ExcludedTitle,
    LockScreen,
    SystemAuthorization,
    ProtectedContent,
}

impl PrivacyPauseReason {
    pub const fn code(self) -> &'static str {
        match self {
            Self::SecureInput => "secure_input",
            Self::UnknownPrivacy => "unknown_privacy",
            Self::SensitiveApplication => "sensitive_application",
            Self::SensitiveTitle => "sensitive_title",
            Self::PrivateWindow => "private_window",
            Self::ExcludedApplication => "excluded_application",
            Self::ExcludedWindow => "excluded_window",
            Self::ExcludedTitle => "excluded_title",
            Self::LockScreen => "lock_screen",
            Self::SystemAuthorization => "system_authorization",
            Self::ProtectedContent => "protected_content",
        }
    }
}

impl Display for PrivacyPauseReason {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivacyDecision {
    Allow,
    Skip(PrivacyPauseReason),
    Pause(PrivacyPauseReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivacyPolicy {
    sensitive_applications: BTreeSet<String>,
    excluded_applications: BTreeSet<String>,
    excluded_windows: BTreeSet<String>,
    excluded_title_fragments: Vec<String>,
    private_title_fragments: Vec<String>,
    sensitive_title_fragments: Vec<String>,
    lock_screen_applications: BTreeSet<String>,
    authorization_applications: BTreeSet<String>,
}

impl Default for PrivacyPolicy {
    fn default() -> Self {
        Self {
            sensitive_applications: normalized_set([
                "1password",
                "bitwarden",
                "keepass",
                "keychain access",
                "lastpass",
                "dashlane",
                "proton pass",
                "enpass",
                "nordpass",
                "roboform",
                "passwords",
            ]),
            excluded_applications: BTreeSet::new(),
            excluded_windows: BTreeSet::new(),
            excluded_title_fragments: Vec::new(),
            private_title_fragments: normalized_set([
                "private browsing",
                "incognito",
                "inprivate",
                "private window",
                "隐私窗口",
                "无痕",
            ])
            .into_iter()
            .collect(),
            sensitive_title_fragments: normalized_set([
                "password",
                "密码",
                "sign in",
                "登录",
                "checkout",
                "payment",
                "支付",
                "netflix",
                "hulu",
                "disney+",
                "prime video",
                "hbo max",
                "paramount+",
                "crunchyroll",
                "drm protected",
                "protected content",
                "受保护内容",
            ])
            .into_iter()
            .collect(),
            lock_screen_applications: normalized_set([
                "loginwindow",
                "lockapp",
                "logonui",
                "screensaver",
            ]),
            authorization_applications: normalized_set([
                "securityagent",
                "coreauthui",
                "coreautha",
                "windows security",
                "credential ui",
                "user account control",
                "consent",
            ]),
        }
    }
}

impl PrivacyPolicy {
    pub fn exclude_application(
        &mut self,
        application: impl Into<String>,
    ) -> Result<(), PrivacyPolicyError> {
        let application = normalize(&application.into());
        if application.is_empty() {
            return Err(PrivacyPolicyError::EmptyValue("application"));
        }
        self.excluded_applications.insert(application);
        Ok(())
    }

    pub fn exclude_title_fragment(
        &mut self,
        fragment: impl Into<String>,
    ) -> Result<(), PrivacyPolicyError> {
        let fragment = normalize(&fragment.into());
        if fragment.is_empty() {
            return Err(PrivacyPolicyError::EmptyValue("title fragment"));
        }
        self.excluded_title_fragments.push(fragment);
        Ok(())
    }

    pub fn exclude_window(
        &mut self,
        window_id: impl Into<String>,
    ) -> Result<(), PrivacyPolicyError> {
        let window_id = normalize(&window_id.into());
        if window_id.is_empty() {
            return Err(PrivacyPolicyError::EmptyValue("window id"));
        }
        self.excluded_windows.insert(window_id);
        Ok(())
    }

    pub fn evaluate(&self, context: &PrivacyContext) -> PrivacyDecision {
        if context.secure_input_active {
            return PrivacyDecision::Pause(PrivacyPauseReason::SecureInput);
        }
        if context.lock_screen_active {
            return PrivacyDecision::Pause(PrivacyPauseReason::LockScreen);
        }
        if context.system_authorization_active {
            return PrivacyDecision::Pause(PrivacyPauseReason::SystemAuthorization);
        }
        if context.protected_content_active {
            return PrivacyDecision::Pause(PrivacyPauseReason::ProtectedContent);
        }

        let application = normalize(&context.application_id);
        if self.excluded_applications.contains(&application) {
            return PrivacyDecision::Skip(PrivacyPauseReason::ExcludedApplication);
        }
        if self
            .excluded_windows
            .contains(&normalize(&context.window_id))
        {
            return PrivacyDecision::Skip(PrivacyPauseReason::ExcludedWindow);
        }
        let title = context.title.as_deref().map(normalize).unwrap_or_default();
        if self
            .excluded_title_fragments
            .iter()
            .any(|fragment| title.contains(fragment))
        {
            return PrivacyDecision::Skip(PrivacyPauseReason::ExcludedTitle);
        }
        if self.lock_screen_applications.contains(&application) {
            return PrivacyDecision::Pause(PrivacyPauseReason::LockScreen);
        }
        if self.authorization_applications.contains(&application) {
            return PrivacyDecision::Pause(PrivacyPauseReason::SystemAuthorization);
        }
        if self
            .sensitive_applications
            .iter()
            .any(|sensitive| application.contains(sensitive))
        {
            return PrivacyDecision::Pause(PrivacyPauseReason::SensitiveApplication);
        }
        if self
            .private_title_fragments
            .iter()
            .any(|fragment| title.contains(fragment))
        {
            return PrivacyDecision::Pause(PrivacyPauseReason::PrivateWindow);
        }
        if self
            .sensitive_title_fragments
            .iter()
            .any(|fragment| title.contains(fragment))
        {
            return PrivacyDecision::Pause(PrivacyPauseReason::SensitiveTitle);
        }
        if !context.privacy_known {
            return PrivacyDecision::Pause(PrivacyPauseReason::UnknownPrivacy);
        }
        PrivacyDecision::Allow
    }

    /// Stable identifier written into each frozen evidence snapshot.
    pub fn version(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(PRIVACY_POLICY_NAMESPACE.as_bytes());
        hash.update([0]);
        for value in &self.sensitive_applications {
            hash_field(&mut hash, b"sensitive-application", value);
        }
        for value in &self.excluded_applications {
            hash_field(&mut hash, b"excluded-application", value);
        }
        for value in &self.excluded_windows {
            hash_field(&mut hash, b"excluded-window", value);
        }
        let mut title_fragments = self.excluded_title_fragments.clone();
        title_fragments.sort();
        for value in &title_fragments {
            hash_field(&mut hash, b"excluded-title", value);
        }
        let mut private_fragments = self.private_title_fragments.clone();
        private_fragments.sort();
        for value in &private_fragments {
            hash_field(&mut hash, b"private-title", value);
        }
        let mut sensitive_fragments = self.sensitive_title_fragments.clone();
        sensitive_fragments.sort();
        for value in &sensitive_fragments {
            hash_field(&mut hash, b"sensitive-title", value);
        }
        for value in &self.lock_screen_applications {
            hash_field(&mut hash, b"lock-screen-application", value);
        }
        for value in &self.authorization_applications {
            hash_field(&mut hash, b"authorization-application", value);
        }
        format!(
            "{PRIVACY_POLICY_NAMESPACE}#{}",
            hex::encode(hash.finalize())
        )
    }
}

fn hash_field(hash: &mut Sha256, kind: &[u8], value: &str) {
    hash.update((kind.len() as u64).to_le_bytes());
    hash.update(kind);
    hash.update((value.len() as u64).to_le_bytes());
    hash.update(value.as_bytes());
}

fn normalized_set(values: impl IntoIterator<Item = &'static str>) -> BTreeSet<String> {
    values.into_iter().map(normalize).collect()
}

fn normalize(value: &str) -> String {
    value.trim().to_lowercase()
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PrivacyPolicyError {
    #[error("privacy policy {0} must not be empty")]
    EmptyValue(&'static str),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(application: &str, title: &str) -> PrivacyContext {
        PrivacyContext::observed(application, "window-1").with_title(title)
    }

    #[test]
    fn default_policy_blocks_sensitive_surfaces() {
        let policy = PrivacyPolicy::default();
        assert_eq!(
            policy.evaluate(&context("1Password", "Vault")),
            PrivacyDecision::Pause(PrivacyPauseReason::SensitiveApplication)
        );
        assert_eq!(
            policy.evaluate(&context("Google Chrome", "Incognito")),
            PrivacyDecision::Pause(PrivacyPauseReason::PrivateWindow)
        );
        assert_eq!(
            policy.evaluate(&context("Google Chrome", "Checkout - Shop")),
            PrivacyDecision::Pause(PrivacyPauseReason::SensitiveTitle)
        );
        assert_eq!(
            policy.evaluate(&context("loginwindow", "Login")),
            PrivacyDecision::Pause(PrivacyPauseReason::LockScreen)
        );
        assert_eq!(
            policy.evaluate(&context("SecurityAgent", "Authentication")),
            PrivacyDecision::Pause(PrivacyPauseReason::SystemAuthorization)
        );
    }

    #[test]
    fn unknown_privacy_and_explicit_signals_fail_closed() {
        let policy = PrivacyPolicy::default();
        let unknown = PrivacyContext::unknown("Example", "window-1").with_title("Editor");
        assert!(!unknown.privacy_known());
        assert!(context("Example", "Editor").privacy_known());
        assert_eq!(
            policy.evaluate(&unknown),
            PrivacyDecision::Pause(PrivacyPauseReason::UnknownPrivacy)
        );
        let unknown_password_manager =
            PrivacyContext::unknown("1Password", "window-1").with_title("Vault");
        assert_eq!(
            policy.evaluate(&unknown_password_manager),
            PrivacyDecision::Pause(PrivacyPauseReason::SensitiveApplication)
        );

        let secure = context("Example", "Editor").with_secure_input_active(true);
        assert_eq!(
            policy.evaluate(&secure),
            PrivacyDecision::Pause(PrivacyPauseReason::SecureInput)
        );

        let locked = context("Example", "Editor").with_lock_screen_active(true);
        assert_eq!(
            policy.evaluate(&locked),
            PrivacyDecision::Pause(PrivacyPauseReason::LockScreen)
        );

        let protected = context("Example", "Editor").with_protected_content_active(true);
        assert_eq!(
            policy.evaluate(&protected),
            PrivacyDecision::Pause(PrivacyPauseReason::ProtectedContent)
        );
    }

    #[test]
    fn user_exclusions_are_skipped_before_capture() {
        let mut policy = PrivacyPolicy::default();
        policy.exclude_application("Secret Chat").unwrap();
        policy.exclude_window("window-secret").unwrap();
        policy.exclude_title_fragment("Private Project").unwrap();

        assert_eq!(
            policy.evaluate(&context("secret chat", "Messages")),
            PrivacyDecision::Skip(PrivacyPauseReason::ExcludedApplication)
        );
        assert_eq!(
            policy.evaluate(&context("Example", "Private Project Notes")),
            PrivacyDecision::Skip(PrivacyPauseReason::ExcludedTitle)
        );
        assert_eq!(
            policy.evaluate(&PrivacyContext::observed("Example", "window-secret")),
            PrivacyDecision::Skip(PrivacyPauseReason::ExcludedWindow)
        );
        assert_eq!(
            policy.evaluate(&context("Example", "Editor")),
            PrivacyDecision::Allow
        );
        assert!(policy.exclude_application("  ").is_err());
    }

    #[test]
    fn version_changes_with_effective_policy() {
        let mut policy = PrivacyPolicy::default();
        let initial = policy.version();
        assert!(initial.starts_with(PRIVACY_POLICY_NAMESPACE));
        assert_eq!(initial, policy.clone().version());
        policy.exclude_application("Secret").unwrap();
        assert_ne!(initial, policy.version());
        let after_application = policy.version();
        policy.exclude_window("window-secret").unwrap();
        assert_ne!(after_application, policy.version());
    }

    #[test]
    fn debug_output_redacts_window_title() {
        let output = format!("{:?}", context("Example", "Secret Project"));
        assert!(!output.contains("Secret Project"));
        assert!(output.contains("has_title: true"));
    }
}
