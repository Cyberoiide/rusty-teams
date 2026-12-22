use session::{App, Scope, Session, jwt_claim_names};

use crate::BoxedResult;

const DEFAULT_SCOPES: [&str; 4] = [
    "https://graph.microsoft.com/Mail.Read",
    "https://graph.microsoft.com/Mail.ReadWrite",
    "https://outlook.office.com/Mail.Read",
    "https://graph.microsoft.com/Calendars.Read",
];

/// Ask Teams' tab for each scope and print what it granted. Never prints a token.
pub async fn run(session: &Session, scopes: Vec<String>) -> BoxedResult<()> {
    let scopes = if scopes.is_empty() {
        DEFAULT_SCOPES.map(str::to_owned).to_vec()
    } else {
        scopes
    };
    for scope in scopes {
        let Some((resource, name)) = scope.rsplit_once('/') else {
            println!("{scope}  refused: expected <resource>/<name>");
            continue;
        };
        let requested = Scope::new(resource.to_owned(), name.to_owned());
        match session.access_token(App::Teams, &requested, false).await {
            Ok(token) => match jwt_claim_names(&token) {
                Ok((aud, scp)) => println!("{scope}  aud={aud}  scp={scp}"),
                Err(error) => println!("{scope}  refused: unreadable token: {error}"),
            },
            Err(error) => println!("{scope}  refused: {error}"),
        }
    }
    Ok(())
}
