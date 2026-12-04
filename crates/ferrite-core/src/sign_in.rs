//! Whether a turn's failure says its Provider's CLI has no sign-in to use,
//! so a window offers to sign that CLI in on its Machine (ADR 0051).

use crate::provider::Provider;

/// What each CLI says, lowercased, when it has no sign-in or one gone bad.
fn phrases(provider: Provider) -> &'static [&'static str] {
    match provider {
        Provider::Claude => &[
            "not logged in",
            "please run /login",
            "authentication_failed",
            "oauth token has expired",
            "oauth token revoked",
        ],
        Provider::Codex => &[
            "401 unauthorized",
            "not logged in",
            "sign in again",
            "log in again",
        ],
        Provider::Grok => &["not signed in", "not authenticated", "authentication required"],
        // With no sign-in chosen, 0.72.0 falls back to an API key it lacks.
        Provider::Gemini => &[
            "api key is missing",
            "authentication required",
            "manual authorization is required",
        ],
    }
}

/// Whether `failure`, a turn's failure as `provider`'s CLI said it, means
/// that CLI is signed out.
pub fn signed_out(provider: Provider, failure: &str) -> bool {
    let failure = failure.to_lowercase();
    phrases(provider)
        .iter()
        .any(|phrase| failure.contains(phrase))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_clis_own_signed_out_failure_reads_as_signed_out() {
        assert!(signed_out(
            Provider::Claude,
            "api_error: Not logged in \u{b7} Please run /login"
        ));
        assert!(signed_out(
            Provider::Claude,
            "API Error: 401 {\"type\":\"error\",\"error\":{\"type\":\"authentication_error\",\"message\":\"OAuth token has expired.\"}}"
        ));
        assert!(signed_out(Provider::Claude, "authentication_failed"));
        assert!(signed_out(
            Provider::Codex,
            "unexpected status 401 Unauthorized: Missing bearer or basic authentication in header"
        ));
        assert!(signed_out(
            Provider::Codex,
            "Your access token could not be refreshed. Please log out and sign in again."
        ));
        assert!(signed_out(Provider::Grok, "You are not authenticated."));
        assert!(signed_out(
            Provider::Grok,
            "Authentication required: no auth method id provided"
        ));
        // `gemini --acp` 0.72.0's `session/new` error with no sign-in.
        assert!(signed_out(Provider::Gemini, "Gemini API key is missing or not configured."));
    }

    #[test]
    fn any_other_failure_does_not() {
        assert!(!signed_out(Provider::Claude, "API Error: 529 overloaded"));
        assert!(!signed_out(Provider::Codex, "stream disconnected before completion"));
        assert!(!signed_out(Provider::Grok, "API error (status 400 Bad Request): invalid-argument"));
        assert!(!signed_out(Provider::Gemini, "Quota exceeded for quota metric 'Gemini 2.5 Pro Requests'"));
        assert!(
            !signed_out(Provider::Claude, "unexpected status 401 Unauthorized"),
            "a Codex phrase is not Claude's"
        );
    }
}
