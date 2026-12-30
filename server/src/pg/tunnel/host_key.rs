//! The key by which an SSH server is known.

use russh::keys::{Algorithm, EcdsaCurve, HashAlg, PublicKey};
use serde::Serialize;

/// What a person can compare with what `ssh-keygen -l` or the hoster says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shown {
    pub kind: &'static str,
    pub fingerprint: String,
}

pub fn show(key: &PublicKey) -> Shown {
    let kind = match key.algorithm() {
        Algorithm::Ed25519 => "ED25519",
        Algorithm::Ecdsa { .. } => "ECDSA",
        Algorithm::Rsa { .. } => "RSA",
        _ => "",
    };
    Shown { kind, fingerprint: key.fingerprint(HashAlg::Sha256).to_string() }
}

/// Reads a key as `write` and OpenSSH write it. Its comment means nothing and is left out.
pub fn read(text: &str) -> Result<PublicKey, &'static str> {
    let unreadable = "This is not the key of an SSH server that Rustgres can read.";
    let mut key = PublicKey::from_openssh(text.trim()).map_err(|_| unreadable)?;
    let is_accepted = match key.algorithm() {
        Algorithm::Ed25519 | Algorithm::Rsa { .. } => true,
        Algorithm::Ecdsa { curve } => {
            matches!(curve, EcdsaCurve::NistP256 | EcdsaCurve::NistP384 | EcdsaCurve::NistP521)
        }
        _ => false,
    };
    if !is_accepted {
        return Err(unreadable);
    }
    key.set_comment("");
    Ok(key)
}

pub fn write(key: &PublicKey) -> String {
    let mut key = key.clone();
    key.set_comment("");
    // Only a comment with a line break cannot be written.
    key.to_openssh().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "ssh-ed25519 \
        AAAAC3NzaC1lZDI1NTE5AAAAIK8xbCeNe2XJ8HXTPB/Gar95nRcc+NeRsltOoEnWjjXS";

    #[test]
    fn a_key_is_shown_as_openssh_shows_it() {
        let shown = show(&read(KEY).unwrap());
        assert_eq!(shown.kind, "ED25519");
        assert_eq!(shown.fingerprint, "SHA256:gpKMtHtloNvXkoRe/gRs8MpoPIkVz98u4Pv4R6awwx8");
    }

    #[test]
    fn a_comment_is_left_out() {
        let key = read(&format!(" {KEY} root@bastion\n")).unwrap();
        assert_eq!(key, read(KEY).unwrap());
        assert_eq!(write(&key), KEY);
        assert_eq!(write(&PublicKey::from_openssh(&format!("{KEY} root")).unwrap()), KEY);
    }

    #[test]
    fn other_texts_and_kinds_are_refused() {
        let dsa = "ssh-dss AAAAB3NzaC1kc3MAAACBAOeKeuPVLZXCGMDVSIBdPGO0MyKWxlOOtRXR48yCJ";
        let hardware = "sk-ssh-ed25519@openssh.com AAAAGnNrLXNzaC1lZDI1NTE5QG9wZW5zc2guY29tAAAAIK8x\
                        bCeNe2XJ8HXTPB/Gar95nRcc+NeRsltOoEnWjjXSAAAABHNzaDo=";
        assert!(PublicKey::from_openssh(hardware).is_ok(), "the test must reach the kind");
        for text in ["", "ssh-ed25519", "ssh-ed25519 AAAA", dsa, hardware, "SHA256:gpKM"] {
            assert!(read(text).is_err(), "{text}");
        }
    }
}
