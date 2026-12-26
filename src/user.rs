//! Qui fait la requête : le Core l'a vérifié et le dit par ses en-têtes (`X-Strata-*`) ;
//! Call n'a ni page de connexion ni comptes. Sans ces en-têtes (Call lancé à part, en
//! développement avec `STRATA_CALL_DEV=1`), un administrateur local.
use axum::{extract::FromRequestParts, http::request::Parts, http::StatusCode};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct User {
    pub id: String,
    /// Le nom d'utilisateur.
    pub name: String,
    /// Le nom affiché.
    pub display: String,
    /// Administrateur des serveurs.
    pub admin: bool,
    pub groups: Vec<String>,
    pub lang: String,
    pub theme: String,
    /// Ses droits dans Call, donnés par le Core (`X-Strata-Rights`) ; None : un Core qui ne
    /// les dit pas (aucun droit propre alors).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rights: Option<Vec<String>>,
    /// Les entrées et les canaux que son poste peut prendre et commander (`X-Strata-Station-*`,
    /// Core › Postes) ; None : tout.
    #[serde(skip)]
    pub inputs: Option<Vec<String>>,
    #[serde(skip)]
    pub outputs: Option<Vec<String>>,
    /// Les canaux qu'il peut préparer (`X-Strata-Station-Prep-Outputs`) ; None : tous.
    #[serde(skip)]
    pub prep: Option<Vec<String>>,
    /// Son poste (Core › Postes) : l'identifiant (`open` : non déclaré), le nom.
    #[serde(skip)]
    pub station: Option<(String, String)>,
}

/// Un en-tête encodé en pourcentage.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl User {
    /// Son poste a-t-il accès à cette entrée ?
    pub fn takes(&self, input: &str) -> bool {
        self.inputs
            .as_ref()
            .is_none_or(|l| l.iter().any(|x| x == input))
    }

    /// Son poste prépare-t-il ce canal (None : l'un au moins) ?
    pub fn prepares(&self, output: Option<&str>) -> bool {
        self.prep
            .as_ref()
            .is_none_or(|l| output.map_or(!l.is_empty(), |o| l.iter().any(|x| x == o)))
    }

    /// Voit-il ce canal : il y a l'antenne, ou le prépare.
    pub fn sees(&self, output: &str) -> bool {
        self.drives(output) || self.prepares(Some(output))
    }

    /// Son poste a-t-il l'antenne de ce canal ?
    pub fn drives(&self, output: &str) -> bool {
        self.outputs
            .as_ref()
            .is_none_or(|l| l.iter().any(|x| x == output))
    }

    pub fn from_headers(h: &axum::http::HeaderMap) -> Option<User> {
        let get = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).map(str::to_string);
        let id = get("x-strata-user-id")?;
        let list = |k: &str| -> Option<Vec<String>> {
            get(k).filter(|v| v.trim() != "*").map(|v| {
                v.split(',')
                    .map(str::trim)
                    .filter(|x| !x.is_empty())
                    .map(decode)
                    .collect()
            })
        };
        Some(User {
            id,
            name: decode(&get("x-strata-user").unwrap_or_default()),
            display: decode(&get("x-strata-user-name").unwrap_or_default()),
            admin: get("x-strata-admin").as_deref() == Some("1"),
            groups: get("x-strata-groups")
                .unwrap_or_default()
                .split(',')
                .filter(|g| !g.is_empty())
                .map(str::to_string)
                .collect(),
            lang: get("x-strata-lang").unwrap_or_default(),
            theme: get("x-strata-theme").unwrap_or_default(),
            rights: get("x-strata-rights").map(|v| {
                v.split(',')
                    .map(str::trim)
                    .filter(|x| !x.is_empty())
                    .map(str::to_string)
                    .collect()
            }),
            inputs: list("x-strata-station-inputs"),
            outputs: list("x-strata-station-outputs"),
            prep: list("x-strata-station-prep-outputs"),
            station: get("x-strata-station")
                .filter(|v| !v.trim().is_empty())
                .map(|id| {
                    (
                        id,
                        decode(&get("x-strata-station-name").unwrap_or_default()),
                    )
                }),
        })
    }

    /// En développement : un administrateur local.
    fn dev() -> User {
        User {
            id: "dev".into(),
            name: "dev".into(),
            display: "Développement".into(),
            admin: true,
            ..User::default()
        }
    }

    /// Ce qu'il peut faire : un administrateur tout, sinon les droits donnés par le Core.
    pub fn can(&self, right: &str) -> bool {
        self.admin
            || self
                .rights
                .as_ref()
                .is_some_and(|r| r.iter().any(|x| x == right))
    }
}

impl<S: Send + Sync> FromRequestParts<S> for User {
    type Rejection = (StatusCode, String);

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        if let Some(u) = User::from_headers(&parts.headers) {
            return Ok(u);
        }
        if std::env::var("STRATA_CALL_DEV").is_ok_and(|v| v == "1") {
            return Ok(User::dev());
        }
        Err((
            StatusCode::UNAUTHORIZED,
            "open Call from Strata Core".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers() {
        let mut h = axum::http::HeaderMap::new();
        assert!(User::from_headers(&h).is_none());
        h.insert("x-strata-user-id", "u1".parse().unwrap());
        h.insert("x-strata-user-name", "Ann%20L%C3%A9vy".parse().unwrap());
        h.insert("x-strata-groups", "g1,g2".parse().unwrap());
        h.insert(
            "x-strata-rights",
            "call.access, call.invite".parse().unwrap(),
        );
        let u = User::from_headers(&h).unwrap();
        assert_eq!(
            (u.display.as_str(), u.admin, u.groups.len()),
            ("Ann Lévy", false, 2)
        );
        assert!(u.can("call.invite"));
        assert!(!u.can("call.off"));
        assert_eq!(decode("100%"), "100%");
        // Deux droits par canal : l'antenne du 1, la préparation du 2.
        assert!(u.prepares(None) && u.sees("1") && u.station.is_none());
        h.insert("x-strata-station", "s1".parse().unwrap());
        h.insert("x-strata-station-name", "Poste%201".parse().unwrap());
        h.insert("x-strata-station-outputs", "1".parse().unwrap());
        h.insert("x-strata-station-prep-outputs", "2".parse().unwrap());
        let u = User::from_headers(&h).unwrap();
        assert!(u.drives("1") && !u.drives("2") && u.sees("2") && !u.sees("3"));
        assert!(u.prepares(Some("2")) && !u.prepares(Some("1")) && u.prepares(None));
        assert_eq!(u.station, Some(("s1".into(), "Poste 1".into())));
        h.insert("x-strata-station-prep-outputs", "".parse().unwrap());
        assert!(!User::from_headers(&h).unwrap().prepares(None));
        h.insert("x-strata-admin", "1".parse().unwrap());
        assert!(User::from_headers(&h).unwrap().can("call.off"));
    }
}
