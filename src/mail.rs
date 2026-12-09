//! L'e-mail d'invitation. Le Core n'offre pas encore d'envoi d'e-mail aux applis (son SMTP sert
//! à ses alertes) : Call a son propre serveur SMTP, réglé dans le Core (Réglages › Call).
use lettre::{
    message::{header::ContentType, Mailbox, MultiPart, SinglePart},
    transport::smtp::authentication::Credentials,
    Message, SmtpTransport, Transport,
};

use crate::{config::Settings, model::Invite};

/// Le texte de l'invitation (simple : l'émission, l'heure, le lien, son ouverture).
pub fn body(inv: &Invite, link: &str, now: u64) -> (String, String, String) {
    let when = match inv.air {
        Some(t) => {
            let w = crate::model::when(t, now);
            if w.contains(' ') {
                format!(" le {w}")
            } else {
                format!(" à {w}")
            }
        }
        None => String::new(),
    };
    let opens = if inv.opens > now + 5 * 60_000 {
        format!("Le lien s'ouvre le {}.", crate::model::when(inv.opens, 0))
    } else {
        String::new()
    };
    let show = if inv.show.is_empty() {
        String::new()
    } else {
        format!(" dans {}", inv.show)
    };
    let subject = if inv.show.is_empty() {
        "Votre invitation".to_string()
    } else {
        format!("Votre invitation · {}", inv.show)
    };
    let text = format!(
        "Bonjour {},\n\nVous êtes invité{show}{when}.\n\nOuvrez ce lien sur votre téléphone ou votre ordinateur, de préférence avec des écouteurs :\n{link}\n{}\nRien à installer.\n",
        inv.name,
        if opens.is_empty() { String::new() } else { format!("{opens}\n") }
    );
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let html = format!(
        "<p>Bonjour {},</p><p>Vous êtes invité{}{}.</p><p><a href=\"{}\" style=\"display:inline-block;padding:12px 20px;background:#8fa3ff;color:#0b1236;border-radius:10px;text-decoration:none;font-weight:700\">Rejoindre</a></p>{}<p style=\"color:#666\">De préférence avec des écouteurs. Rien à installer.</p>",
        esc(&inv.name),
        esc(&show),
        esc(&when),
        esc(link),
        if opens.is_empty() { String::new() } else { format!("<p>{}</p>", esc(&opens)) }
    );
    (subject, text, html)
}

/// Envoie l'invitation (bloquant).
pub fn send(s: &Settings, inv: &Invite, link: &str) -> Result<(), String> {
    if s.smtp_host.is_empty() || s.smtp_from.is_empty() {
        return Err("SMTP not configured".into());
    }
    let from: Mailbox = s.smtp_from.parse().map_err(|e| format!("from: {e}"))?;
    let to: Mailbox = format!("{} <{}>", inv.name.replace(['<', '>', '"'], ""), inv.email)
        .parse()
        .or_else(|_| inv.email.parse())
        .map_err(|e| format!("to: {e}"))?;
    let (subject, text, html) = body(inv, link, crate::model::now_ms());
    let msg = Message::builder()
        .from(from)
        .to(to)
        .subject(subject)
        .multipart(
            MultiPart::alternative()
                .singlepart(
                    SinglePart::builder()
                        .header(ContentType::TEXT_PLAIN)
                        .body(text),
                )
                .singlepart(
                    SinglePart::builder()
                        .header(ContentType::TEXT_HTML)
                        .body(html),
                ),
        )
        .map_err(|e| e.to_string())?;
    let builder = match s.smtp_security.as_str() {
        "tls" => SmtpTransport::relay(&s.smtp_host).map_err(|e| e.to_string())?,
        "none" => SmtpTransport::builder_dangerous(&s.smtp_host),
        _ => SmtpTransport::starttls_relay(&s.smtp_host).map_err(|e| e.to_string())?,
    };
    let mut builder = builder
        .port(s.smtp_port)
        .timeout(Some(std::time::Duration::from_secs(15)));
    if !s.smtp_user.is_empty() {
        builder = builder.credentials(Credentials::new(s.smtp_user.clone(), s.smtp_pass.clone()));
    }
    builder
        .build()
        .send(&msg)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invitation_text() {
        let inv = Invite {
            name: "Claire <Martin>".into(),
            show: "France Soir".into(),
            air: Some(1_765_310_100_000),
            opens: 1_765_306_500_000,
            ..Invite::default()
        };
        // Le fuseau de l'essai : celui de la machine ; on compare à ce que dit `when`.
        let w = crate::model::when(1_765_310_100_000, 0);
        let (subject, text, html) = body(&inv, "https://call.exemple.fr/j/abc", 0);
        assert_eq!(subject, "Votre invitation · France Soir");
        assert!(text.contains(&format!("dans France Soir le {w}")) && text.contains("/j/abc"));
        assert!(text.contains("Le lien s'ouvre le"));
        let (_, text, _) = body(&inv, "x", 1_765_306_500_000);
        assert!(!text.contains("s'ouvre"));
        assert!(html.contains("Claire &lt;Martin&gt;"));
        assert!(send(&Settings::default(), &inv, "x").is_err());
    }
}
