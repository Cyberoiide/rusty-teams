use base64::Engine;

/// The `aud` and `scp` claims of a JWT. Reads nothing else from the payload.
/// Error texts are fixed or come from the JSON parser, never from the decoder:
/// a base64 error names the offending byte, which is part of the token.
pub fn jwt_claim_names(jwt: &str) -> Result<(String, String), String> {
    let mut parts = jwt.split('.');
    let (Some(_), Some(payload), Some(_), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("not a JWT: expected three dot-separated parts".to_owned());
    };
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|_| "payload is not base64url".to_owned())?;
    let claims: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("payload is not JSON: {error}"))?;
    let aud = claims
        .get("aud")
        .and_then(|value| value.as_str())
        .ok_or("no aud claim")?
        .to_owned();
    let scp = claims
        .get("scp")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_owned();
    Ok((aud, scp))
}

#[cfg(test)]
mod tests {
    use base64::Engine;

    use super::*;

    #[test]
    fn reads_aud_and_scp_only() {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            r#"{"aud":"https://graph.microsoft.com","scp":"Mail.Read User.Read","upn":"x@y"}"#,
        );
        let jwt = format!("e30.{payload}.sig");
        assert_eq!(
            jwt_claim_names(&jwt).unwrap(),
            (
                "https://graph.microsoft.com".into(),
                "Mail.Read User.Read".into()
            )
        );
    }

    #[test]
    fn rejects_non_jwt() {
        assert!(jwt_claim_names("nope").is_err());
    }

    #[test]
    fn base64_error_has_fixed_text() {
        assert_eq!(
            jwt_claim_names("e30.a$b.sig").unwrap_err(),
            "payload is not base64url"
        );
    }
}
