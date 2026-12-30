//! Decides whether saved secrets may be used after a connection was changed.
//!
//! A secret goes only where the user has entered it for, and never in a less safe way. Otherwise
//! anybody at a browser that is logged in could send it to a server of their own.

use super::ssh::{self, Hop};
use crate::{
    error::ApiError,
    store::{SavedConnection, SavedSsh, Secrets, SshLogin, SslMode},
};
use serde_json::json;

/// `new` holds the changed settings, and `given` the secrets that were entered with them. The
/// saved secrets themselves are not needed, so this works after the encryption key was lost.
pub fn check(
    saved: &SavedConnection,
    new: &SavedConnection,
    given: &Secrets,
) -> Result<(), ApiError> {
    let is_other = |one: &SavedSsh, two: &SavedSsh| !one.is_same_login(two);
    let previous = match (&saved.ssh, &new.ssh) {
        (Some(old), Some(new)) if is_other(old, new) => {
            let is_same = (&old.host, old.port, &old.user) == (&new.host, new.port, &new.user);
            Some(if is_same { "way to the SSH server" } else { "SSH server" })
        }
        _ => None,
    };
    let again = ssh_again(saved, new, given);
    let reason = if let Some(previous) = previous {
        Some(format!("is only for the previous {previous}"))
    } else if (&saved.host, saved.port) != (&new.host, new.port) {
        Some("is only for the previous host and port".into())
    } else if saved.ssh.is_some() != new.ssh.is_some() {
        Some("is only for the previous way to the database".into())
    } else if new.ssl_mode < saved.ssl_mode {
        Some("was entered for a stricter SSL mode".into())
    } else if new.ssl_mode == SslMode::VerifyFull
        && saved.ssl_mode == SslMode::VerifyFull
        && new.ca_cert != saved.ca_cert
    {
        Some("was entered for another CA certificate".into())
    } else {
        None
    };
    let reason = reason.filter(|_| saved.has_password && given.password.is_none());
    let mut names: Vec<_> = again.iter().map(Hop::name).collect();
    if reason.is_some() {
        names.push("the password".into());
    }
    let previous =
        format!("only for the previous {}.", previous.unwrap_or("way to the SSH server"));
    let message = match (&reason, again.is_empty()) {
        (None, true) => return Ok(()),
        (Some(reason), true) => format!("Enter the password again. The saved one {reason}."),
        _ => format!("Enter the secrets of {} again. The saved ones are {previous}", list(&names)),
    };
    let mut fields: Vec<_> = again.iter().map(field).collect();
    if reason.is_some() {
        fields.insert(0, "password".into());
    }
    let beside = Some(Box::new(("enterAgain", json!(fields))));
    Err(ApiError { beside, ..ApiError::invalid(message) })
}

fn list(names: &[String]) -> String {
    match names {
        [before @ .., last] if !before.is_empty() => format!("{} and {last}", before.join(", ")),
        names => names.concat(),
    }
}

/// What the page calls the fields of this server.
fn field(hop: &Hop) -> String {
    hop.jump.map_or("ssh".into(), |number| format!("jump{number}"))
}

/// The servers that would get a secret of another one. The one with the same name before tells whether
/// there was a secret at all.
fn ssh_again<'a>(
    saved: &SavedConnection,
    new: &'a SavedConnection,
    given: &Secrets,
) -> Vec<Hop<'a>> {
    let saved = ssh::way(saved);
    let mut way = ssh::way(new);
    way.retain(|hop| {
        if saved.iter().any(|saved| hop.server.is_same_login(saved.server)) {
            return false;
        }
        let Some(before) = saved.iter().find(|saved| saved.jump == hop.jump) else { return false };
        let (before, given) = (before.server, given.ssh(hop.position));
        match hop.server.login {
            SshLogin::Password => before.has_password && given.password.is_none(),
            // A new key also replaces the passphrase.
            SshLogin::Key => before.has_private_key && given.private_key.is_none(),
        }
    });
    way
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{pg::tunnel::host_key, store::SshSecrets};

    fn direct() -> SavedConnection {
        SavedConnection {
            id: "a".into(),
            name: "shop".into(),
            host: "db".into(),
            port: 5432,
            database: "shop".into(),
            user: "me".into(),
            ssl_mode: SslMode::Require,
            ca_cert: None,
            read_only: false,
            color: None,
            default_schema: None,
            has_password: true,
            ssh: None,
        }
    }

    fn tunnelled(login: SshLogin) -> SavedConnection {
        let ssh = SavedSsh {
            host: "bastion".into(),
            port: 22,
            user: "ana".into(),
            login,
            approved: None,
            has_password: login == SshLogin::Password,
            has_private_key: login == SshLogin::Key,
            has_passphrase: login == SshLogin::Key,
            through: None,
        };
        SavedConnection { ssh: Some(ssh), ..direct() }
    }

    fn strict() -> SavedConnection {
        SavedConnection {
            ssl_mode: SslMode::VerifyFull,
            ca_cert: Some("one".into()),
            ..tunnelled(SshLogin::Key)
        }
    }

    /// What must be entered again, and the message.
    fn asked(
        saved: &SavedConnection,
        new: &SavedConnection,
        given: &Secrets,
    ) -> Option<(Vec<String>, String)> {
        let error = check(saved, new, given).err()?;
        assert_eq!((error.status.as_u16(), error.code), (400, "invalid"));
        let fields = serde_json::from_value(error.body()["enterAgain"].clone()).unwrap();
        Some((fields, error.message))
    }

    fn fields(saved: &SavedConnection, new: &SavedConnection, given: &Secrets) -> Vec<String> {
        asked(saved, new, given).map(|(fields, _)| fields).unwrap_or_default()
    }

    type Change = fn(&mut SavedConnection);

    fn with(saved: &SavedConnection, changes: &[Change]) -> SavedConnection {
        let mut new = saved.clone();
        changes.iter().for_each(|change| change(&mut new));
        new
    }

    /// Changes that concern neither who gets the secrets nor how.
    const HARMLESS: [Change; 7] = [
        |c| c.name = "other".into(),
        |c| c.color = Some("red".into()),
        |c| c.database = "other".into(),
        |c| c.user = "other".into(),
        |c| c.default_schema = Some("sales".into()),
        |c| c.read_only = true,
        |c| c.ssh.as_mut().unwrap().approved = host_key::read(HOST_KEY).ok(),
    ];
    const HOST_KEY: &str = "ssh-ed25519 \
        AAAAC3NzaC1lZDI1NTE5AAAAIK8xbCeNe2XJ8HXTPB/Gar95nRcc+NeRsltOoEnWjjXS";
    /// The password would reach another server, or be sent in a less safe way.
    const PASSWORD: [Change; 7] = [
        |c| c.host = "other".into(),
        |c| c.port = 1,
        |c| c.ssl_mode = SslMode::Require,
        |c| c.ssl_mode = SslMode::Prefer,
        |c| c.ssl_mode = SslMode::Disable,
        |c| c.ca_cert = Some("two".into()),
        |c| c.ca_cert = None,
    ];
    /// Another SSH server would get its secrets, and could pass the password on.
    const BOTH: [Change; 3] = [
        |c| c.ssh.as_mut().unwrap().host = "other".into(),
        |c| c.ssh.as_mut().unwrap().port = 23,
        |c| c.ssh.as_mut().unwrap().user = "eva".into(),
    ];

    #[test]
    fn each_change_asks_for_what_it_would_give_away() {
        let nothing = Secrets::default();
        let expected = [
            (&HARMLESS[..], vec![]),
            (&PASSWORD[..], vec!["password"]),
            (&BOTH[..], vec!["password", "ssh"]),
        ];
        let saved = strict();
        for (i, (changes, wanted)) in expected.iter().enumerate() {
            for (n, change) in changes.iter().enumerate() {
                let new = with(&saved, &[*change]);
                assert_eq!(&fields(&saved, &new, &nothing), wanted, "{i} {n}");
                // Together with another one, whichever asks for more decides.
                for (others, also) in &expected {
                    for other in *others {
                        let wanted = if also.len() > wanted.len() { also } else { wanted };
                        let new = with(&saved, &[*change, *other]);
                        assert_eq!(&fields(&saved, &new, &nothing), wanted, "{i} {n} {new:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn what_was_entered_is_not_asked_for() {
        let saved = strict();
        let new = with(&saved, &[BOTH[0]]);
        let password = || Some("p".into());
        let only_password = Secrets { password: password(), ..Secrets::default() };
        let ssh = |secrets| vec![secrets];
        let key = SshSecrets { private_key: password(), ..SshSecrets::default() };
        let only_key = Secrets { ssh: ssh(key), ..Secrets::default() };
        let passphrase = SshSecrets { passphrase: password(), ..SshSecrets::default() };
        let passphrase = Secrets { ssh: ssh(passphrase), ..only_password.clone() };
        let other = SshSecrets { password: password(), ..SshSecrets::default() };
        let other = Secrets { ssh: ssh(other), ..only_password.clone() };
        let both = Secrets { password: password(), ..only_key.clone() };
        assert_eq!(fields(&saved, &new, &only_password), ["ssh"]);
        assert_eq!(fields(&saved, &new, &only_key), ["password"]);
        assert_eq!(fields(&saved, &new, &passphrase), ["ssh"], "the key itself is missing");
        assert_eq!(fields(&saved, &new, &other), ["ssh"], "it logs in with a key");
        assert!(fields(&saved, &new, &both).is_empty());
        // An empty one is an answer too: there is none.
        let empty = SshSecrets { private_key: Some("".into()), ..SshSecrets::default() };
        let none = Secrets { password: Some("".into()), ssh: ssh(empty) };
        assert!(fields(&saved, &new, &none).is_empty());

        let saved = tunnelled(SshLogin::Password);
        let new = with(&saved, &[BOTH[2]]);
        assert_eq!(fields(&saved, &new, &both_with_key()), ["ssh"], "it logs in with a password");
        assert!(fields(&saved, &new, &other).is_empty());
    }

    fn both_with_key() -> Secrets {
        let secret = || Some("p".into());
        let key = SshSecrets { private_key: secret(), ..SshSecrets::default() };
        Secrets { password: secret(), ssh: vec![key] }
    }

    #[test]
    fn what_was_not_saved_is_not_asked_for() {
        let nothing = Secrets::default();
        let mut saved = strict();
        saved.has_password = false;
        for change in PASSWORD {
            assert!(fields(&saved, &with(&saved, &[change]), &nothing).is_empty());
        }
        assert_eq!(fields(&saved, &with(&saved, &[BOTH[0]]), &nothing), ["ssh"]);
        saved.ssh.as_mut().unwrap().has_private_key = false;
        assert!(fields(&saved, &with(&saved, &[BOTH[0]]), &nothing).is_empty());
    }

    #[test]
    fn a_tunnel_that_comes_or_goes_changes_who_gets_the_password() {
        let nothing = Secrets::default();
        for login in [SshLogin::Key, SshLogin::Password] {
            for (saved, new) in [(direct(), tunnelled(login)), (tunnelled(login), direct())] {
                assert_eq!(fields(&saved, &new, &nothing), ["password"]);
            }
        }
        // Only the secrets of the chosen way are saved, so there is nothing to protect.
        for (one, other) in
            [(SshLogin::Key, SshLogin::Password), (SshLogin::Password, SshLogin::Key)]
        {
            let (saved, mut new) = (tunnelled(one), tunnelled(other));
            assert!(fields(&saved, &new, &nothing).is_empty());
            new.ssh.as_mut().unwrap().port = 23;
            assert_eq!(fields(&saved, &new, &nothing), ["password"]);
        }
    }

    /// It holds without a tunnel as well.
    #[test]
    fn a_password_is_not_sent_in_a_less_safe_way() {
        use SslMode::*;
        let nothing = Secrets::default();
        let modes = [Disable, Prefer, Require, VerifyFull];
        for (i, before) in modes.into_iter().enumerate() {
            for (n, after) in modes.into_iter().enumerate() {
                let saved = SavedConnection { ssl_mode: before, ..direct() };
                let mut new = SavedConnection { ssl_mode: after, ..direct() };
                assert_eq!(
                    !fields(&saved, &new, &nothing).is_empty(),
                    n < i,
                    "{before:?} {after:?}"
                );
                // The certificate only counts in the strictest mode.
                new.ca_cert = Some("other".into());
                let is_asked = n < i || (before, after) == (VerifyFull, VerifyFull);
                assert_eq!(!fields(&saved, &new, &nothing).is_empty(), is_asked);
            }
        }
    }

    /// Behind these jump hosts, the first one that is called first. Each logs in with a password.
    fn behind(jumps: &[&str]) -> SavedConnection {
        let mut all = tunnelled(SshLogin::Key);
        let last = all.ssh.take().unwrap();
        let server = |host: &&str| SavedSsh {
            host: (*host).into(),
            ..tunnelled(SshLogin::Password).ssh.unwrap()
        };
        let join = |before, server| SavedSsh { through: Some(Box::new(before)), ..server };
        let servers = jumps.iter().map(server).chain([last]);
        SavedConnection { ssh: servers.reduce(join), ..all }
    }

    #[test]
    fn a_changed_way_names_each_server_that_would_get_a_secret_of_another() {
        let nothing = Secrets::default();
        let from = |saved: &[&str], new: &[&str]| fields(&behind(saved), &behind(new), &nothing);
        assert!(from(&["a", "b"], &["a", "b"]).is_empty());
        assert_eq!(from(&["a", "b"], &["x", "b"]), ["password", "jump1", "jump2", "ssh"]);
        assert_eq!(from(&["a", "b"], &["b", "a"]), ["password", "jump1", "jump2", "ssh"]);
        assert_eq!(from(&["a", "b"], &["a", "x"]), ["password", "jump2", "ssh"]);
        assert_eq!(from(&["a", "b"], &["a"]), ["password", "ssh"]);
        assert_eq!(from(&["a", "b"], &["b"]), ["password", "jump1", "ssh"]);
        assert_eq!(from(&["a", "b"], &[]), ["password", "ssh"]);
        // A new one had no secret, so there is nothing to protect.
        assert_eq!(from(&[], &["a", "b"]), ["password", "ssh"]);
        assert_eq!(from(&["a"], &["a", "b"]), ["password", "ssh"]);

        let given = |position| {
            let mut ssh = vec![SshSecrets::default(); 3];
            ssh[position] = SshSecrets {
                password: Some("p".into()),
                private_key: Some("k".into()),
                ..SshSecrets::default()
            };
            Secrets { ssh, ..Secrets::default() }
        };
        let (saved, new) = (behind(&["a", "b"]), behind(&["x", "b"]));
        assert_eq!(fields(&saved, &new, &given(0)), ["password", "jump1", "jump2"]);
        assert_eq!(fields(&saved, &new, &given(1)), ["password", "jump1", "ssh"]);
        assert_eq!(fields(&saved, &new, &given(2)), ["password", "jump2", "ssh"]);
        assert_eq!(
            asked(&saved, &new, &nothing).unwrap().1,
            "Enter the secrets of jump host 1, jump host 2, the SSH server and the password again. \
             The saved ones are only for the previous way to the SSH server."
        );
    }

    #[test]
    fn the_message_says_why() {
        let nothing = Secrets::default();
        let password = Secrets { password: Some("p".into()), ..Secrets::default() };
        let key = SshSecrets { private_key: Some("k".into()), ..SshSecrets::default() };
        let key = Secrets { ssh: vec![key], ..Secrets::default() };
        let message = |changes: &[Change], given: &Secrets| {
            asked(&strict(), &with(&strict(), changes), given).unwrap().1
        };
        let host =
            "Enter the password again. The saved one is only for the previous host and port.";
        assert_eq!(message(&[PASSWORD[0]], &nothing), host);
        assert_eq!(message(&[PASSWORD[1]], &nothing), host);
        assert_eq!(message(&[PASSWORD[0], PASSWORD[4]], &nothing), host);
        assert_eq!(
            message(&[PASSWORD[2]], &nothing),
            "Enter the password again. The saved one was entered for a stricter SSL mode."
        );
        assert_eq!(
            message(&[PASSWORD[5]], &nothing),
            "Enter the password again. The saved one was entered for another CA certificate."
        );
        assert_eq!(
            message(&[|c| c.ssh = None], &nothing),
            "Enter the password again. The saved one is only for the previous way to the database."
        );
        for changes in [&[BOTH[0]][..], &[BOTH[0], PASSWORD[0]]] {
            assert_eq!(
                message(changes, &nothing),
                "Enter the secrets of the SSH server and the password again. The saved ones are \
                 only for the previous SSH server."
            );
        }
        assert_eq!(
            message(&[BOTH[0]], &password),
            "Enter the secrets of the SSH server again. The saved ones are only for the previous \
             SSH server."
        );
        assert_eq!(
            message(&[BOTH[0]], &key),
            "Enter the password again. The saved one is only for the previous SSH server."
        );
    }
}
