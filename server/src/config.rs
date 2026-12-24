use crate::secret::Secret;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Config {
    pub password: Secret,
    pub key: Option<Secret<[u8; 32]>>,
    pub data_dir: PathBuf,
    pub port: u16,
    pub secure_cookie: bool,
    /// It may contain a password.
    pub database_url: Option<Secret>,
}

impl Config {
    pub fn from_env() -> Result<Config, String> {
        Config::from_lookup(|name| std::env::var(name).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Config, String> {
        let get = |name: &str| get(name).filter(|value| !value.is_empty());
        Ok(Config {
            password: password(&get)?.into(),
            key: get("RUSTGRES_KEY").map(|hex| parse_key(&hex).map(Secret::new)).transpose()?,
            data_dir: get("RUSTGRES_DATA_DIR").unwrap_or_else(|| "/data".into()).into(),
            port: match get("RUSTGRES_PORT") {
                None => 8432,
                Some(value) => value
                    .parse()
                    .ok()
                    .filter(|port| *port != 0)
                    .ok_or("RUSTGRES_PORT must be a number from 1 to 65535.")?,
            },
            secure_cookie: match get("RUSTGRES_SECURE_COOKIE").as_deref() {
                None | Some("false") => false,
                Some("true") => true,
                Some(_) => return Err("RUSTGRES_SECURE_COOKIE must be true or false.".into()),
            },
            database_url: get("DATABASE_URL").map(Secret::from),
        })
    }
}

fn password(get: &impl Fn(&str) -> Option<String>) -> Result<String, String> {
    if let Some(password) = get("RUSTGRES_PASSWORD") {
        return Ok(password);
    }
    if let Some(path) = get("RUSTGRES_PASSWORD_FILE") {
        let content = std::fs::read_to_string(&path)
            .map_err(|e| format!("Cannot read RUSTGRES_PASSWORD_FILE {path}: {e}"))?;
        let line = content.strip_suffix('\n').unwrap_or(&content);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            return Err(format!("RUSTGRES_PASSWORD_FILE {path} is empty."));
        }
        return Ok(line.to_owned());
    }
    Err("Set RUSTGRES_PASSWORD, the password you will use to log in. For example:\n\n  \
         docker run -p 127.0.0.1:8432:8432 -v rustgres:/data -e RUSTGRES_PASSWORD=choose-one rustgres"
        .into())
}

fn parse_key(hex: &str) -> Result<[u8; 32], String> {
    let invalid =
        || "RUSTGRES_KEY must be 64 hexadecimal characters. Create one with: openssl rand -hex 32";
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid().into());
    }
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| invalid())?;
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(vars: &[(&str, &str)]) -> Result<Config, String> {
        Config::from_lookup(|name| {
            vars.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string())
        })
    }

    #[test]
    fn password_is_required() {
        for vars in [&[][..], &[("RUSTGRES_PASSWORD", "")][..]] {
            let e = load(vars).unwrap_err();
            assert!(e.contains("RUSTGRES_PASSWORD"), "{e}");
            assert!(e.contains("docker run"), "{e}");
        }
    }

    #[test]
    fn password_file_is_trimmed_of_one_trailing_newline() {
        let dir = tempfile::tempdir().unwrap();
        for (content, expected) in [("s3 \n", "s3 "), ("s3\r\n", "s3"), ("s3\n\n", "s3\n")] {
            let path = dir.path().join("password");
            std::fs::write(&path, content).unwrap();
            let c = load(&[("RUSTGRES_PASSWORD_FILE", path.to_str().unwrap())]).unwrap();
            assert_eq!(c.password.expose(), expected);
        }
    }

    #[test]
    fn missing_password_file_is_named() {
        let e = load(&[("RUSTGRES_PASSWORD_FILE", "/no/such/file")]).unwrap_err();
        assert!(e.contains("/no/such/file"), "{e}");
    }

    #[test]
    fn defaults() {
        let c = load(&[("RUSTGRES_PASSWORD", "x")]).unwrap();
        assert_eq!(c.port, 8432);
        assert_eq!(c.data_dir, PathBuf::from("/data"));
        assert!(!c.secure_cookie);
        assert!(c.key.is_none());
        assert!(c.database_url.is_none());
    }

    #[test]
    fn key_must_be_64_hex_characters() {
        let e = load(&[("RUSTGRES_PASSWORD", "x"), ("RUSTGRES_KEY", "abc")]).unwrap_err();
        assert!(e.contains("openssl rand -hex 32"), "{e}");
        assert!(!e.contains("abc"), "must not echo the key: {e}");
        let hex = "0f".repeat(32);
        let c = load(&[("RUSTGRES_PASSWORD", "x"), ("RUSTGRES_KEY", &hex)]).unwrap();
        assert_eq!(c.key, Some(Secret::new([0x0f; 32])));
        assert!(load(&[("RUSTGRES_PASSWORD", "x"), ("RUSTGRES_KEY", &"é".repeat(32))]).is_err());
    }

    #[test]
    fn secrets_are_not_printed() {
        let hex = "0f".repeat(32);
        let c = load(&[
            ("RUSTGRES_PASSWORD", "hidden-login"),
            ("RUSTGRES_KEY", &hex),
            ("RUSTGRES_DATA_DIR", "/visible"),
            ("DATABASE_URL", "postgres://ana:hidden-url@db/shop"),
        ]);
        let printed = format!("{c:?} {c:#?}");
        assert!(printed.contains("/visible"), "{printed}");
        // The key would be printed as a list of numbers.
        for secret in ["hidden", "15, 15", "15,\n", &hex] {
            assert!(!printed.contains(secret), "{secret}: {printed}");
        }
    }

    #[test]
    fn invalid_port_and_boolean_are_rejected_by_name() {
        for (name, value) in
            [("RUSTGRES_PORT", "0"), ("RUSTGRES_PORT", "x"), ("RUSTGRES_SECURE_COOKIE", "maybe")]
        {
            let e = load(&[("RUSTGRES_PASSWORD", "x"), (name, value)]).unwrap_err();
            assert!(e.contains(name), "{e}");
        }
        assert!(
            load(&[("RUSTGRES_PASSWORD", "x"), ("RUSTGRES_SECURE_COOKIE", "true")])
                .unwrap()
                .secure_cookie
        );
    }
}
