//! Removes a dead Teams login from the page, so Teams goes to the Microsoft sign-in by itself.

/// Page script. Only when the check put into it says that the user has to sign in again, it removes the
/// dead login (the msal entries and all `tmp.auth.v1.` state) and leaves the page, so Teams can
/// not write it back. Else Teams stays on its cached chats, also after the Microsoft login.
/// Returns whether it removed something.
const SCRIPT: &str = include_str!("../assets/forget_sign_in.js");

/// Where the page goes after the old login is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterForget {
    /// An empty page, for a browser that restarts anyway.
    Blank,
    /// Teams again on the same host, which then opens the Microsoft sign-in.
    Teams,
}

pub fn forget_sign_in_script(after: AfterForget) -> String {
    let next = match after {
        AfterForget::Blank => "'about:blank'",
        AfterForget::Teams => "location.origin + '/'",
    };
    script(crate::ASKS_FOR_SIGN_IN_SCRIPT, next)
}

/// The same removal without asking Teams web, for a login that Microsoft refused to renew: Teams
/// can stay on its cached chats without noticing. `login_hint` names the account to sign in, as in
/// [`crate::App::start_url_for`].
pub(crate) fn forget_refused_sign_in_script(login_hint: Option<&str>) -> String {
    let query = login_hint.map_or_else(String::new, |hint| {
        let mut pairs = url::form_urlencoded::Serializer::new(String::new());
        format!("?{}", pairs.append_pair("login_hint", hint).finish())
    });
    script("() => true", &format!("location.origin + '/{query}'"))
}

fn script(asks: &str, next: &str) -> String {
    SCRIPT
        .replace("__ASKS_FOR_SIGN_IN__", asks)
        .replace("__NEXT__", next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_login_goes_to_the_sign_in_of_the_named_account() {
        let plain = forget_refused_sign_in_script(None);
        assert!(plain.contains("location.replace(location.origin + '/')"));
        let named = forget_refused_sign_in_script(Some("ada+x@example.test"));
        assert!(
            named.contains(
                "location.replace(location.origin + '/?login_hint=ada%2Bx%40example.test')"
            )
        );
        let odd = forget_refused_sign_in_script(Some("a');alert('@x"));
        assert!(!odd.contains("alert('"));
    }

    #[test]
    fn the_script_leaves_the_page_and_spares_a_healthy_login() {
        let blank = forget_sign_in_script(AfterForget::Blank);
        let teams = forget_sign_in_script(AfterForget::Teams);
        assert!(blank.contains("location.replace('about:blank')"));
        assert!(teams.contains("location.replace(location.origin + '/')"));
        for script in [blank, teams] {
            assert!(!script.contains("__NEXT__"));
            let asks = script.find("if (!asks) return false").unwrap();
            assert!(asks < script.find("removeItem").unwrap());
            assert!(!script.contains("__ASKS_FOR_SIGN_IN__"));
            assert!(script.contains(crate::ASKS_FOR_SIGN_IN_SCRIPT));
        }
    }
}
