// SPDX-License-Identifier: BSD-3-Clause
use super::keeper::{Ask, Keeper, masked, pbkdf2};
use super::*;
use crate::seal::{self, readers::Set};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use zeroize::Zeroizing;

/// The text that the signatures below are for.
const SAMPLE: &str = "sample";

/// Made with ssh-keygen; the private halves were deleted.
const SSH_ED25519: &str = "\
ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAICkIWtrXHIBI4NsrWPRuRW9jbiah1vpFuFRXvmH9Fmrf";
/// As above.
const SSH_P256: &str = "\
ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBMXY5VXX0HkK2k20\
sdTY91/j6mJ3Jx6ndjDD3kLzITHGK4LSpM+8sNqGmdIA6j+LBb6jVHT3cDYM/BDd1sggtjU=";
/// As above, 2048 bits.
const SSH_RSA: &str = "\
ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQDiuftfpKd79pS2QnJxKdcrI2RLUXLjtry0YSMtnqdZxRqPG7Wx\
wcsYKGBW1cNa13Kj0LTng5K3ZYiYlmY3dz96mcuriT4RWkFXMqfUk2IenD+TpL72qzgMJ+viwCUPsCshVn3dinOk\
cv3km+T8pDbH9IDwQo/c8iXIbKdYC525QVCIuBCIOYJp85Mdtx3QAE0GwJ31cK1yHbNLsoQf0PcSx+B6oBgF6Qnz\
Qmk1MEmAXcqCEcyhwZm336JP4r2zomQnrfNHDTvk+ugL4yGgwuJJCyl1cMBZfeqKn+eKwXxS5q0OlixNE+9yWrEn\
EFSeLv4g852VCZoYlFRa+0HvsvgD";
/// As above, 1024 bits.
const SSH_SHORT: &str = "\
ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAAAgQDBFIHECFQSDtq9FsaFgCPchBTHjJUW9NjkCdPum/OZN/Kxx9YN\
t1SU5p19X6dAoTAKM4ok0aDclS6nZpg07+e9fphKq8GrqBwoY6kN+NyKjEpkX6tHba605akbFGs6MXo6LRD9Tf54\
cwe2jW7PvUnDfuom6bSQr4ero09bjIBuow==";
/// `ssh-keygen -Y sign -n aeon-ledger` of [`SAMPLE`].
const BY_ED25519: &str = "\
U1NIU0lHAAAAAQAAADMAAAALc3NoLWVkMjU1MTkAAAAgKQha2tccgEjg2ytY9G5Fb2NuJqHW+kW4VFe+Yf0Wat8A\
AAALYWVvbi1sZWRnZXIAAAAAAAAABnNoYTUxMgAAAFMAAAALc3NoLWVkMjU1MTkAAABAqccMBqaOycaDC/9iiTrw\
qpYM36+76ekJPPIRBwEmJ5DJH7FdLPL+TINf0lG56Y91LPVEqLbrFWY/cFoYn3/LCA==";
/// As above.
const BY_P256: &str = "\
U1NIU0lHAAAAAQAAAGgAAAATZWNkc2Etc2hhMi1uaXN0cDI1NgAAAAhuaXN0cDI1NgAAAEEExdjlVdfQeQraTbSx\
1Nj3X+PqYncnHqd2MMPeQvMhMcYrgtKkz7yw2oaZ0gDqP4sFvqNUdPdwNgz8EN3WyCC2NQAAAAthZW9uLWxlZGdl\
cgAAAAAAAAAGc2hhNTEyAAAAYwAAABNlY2RzYS1zaGEyLW5pc3RwMjU2AAAASAAAACAoE2kCkGCJsMd+bwJUXOrn\
M7uEYN4luzJXnBNKGLQBrAAAACBQnm+mcylih/DZy/Ouuqj9EBdYoZ2yAztVLIXa5ta0tQ==";
/// As above, with SHA-512, as ssh-keygen does.
const BY_RSA: &str = "\
U1NIU0lHAAAAAQAAARcAAAAHc3NoLXJzYQAAAAMBAAEAAAEBAOK5+1+kp3v2lLZCcnEp1ysjZEtRcuO2vLRhIy2e\
p1nFGo8btbHByxgoYFbVw1rXcqPQtOeDkrdliJiWZjd3P3qZy6uJPhFaQVcyp9STYh6cP5OkvvarOAwn6+LAJQ+w\
KyFWfd2Kc6Ry/eSb5PykNsf0gPBCj9zyJchsp1gLnblBUIi4EIg5gmnzkx23HdAATQbAnfVwrXIds0uyhB/Q9xLH\
4HqgGAXpCfNCaTUwSYBdyoIRzKHBmbffok/ivbOiZCet80cNO+T66AvjIaDC4kkLKXVwwFl96oqf54rBfFLmrQ6W\
LE0T73JasScQVJ4u/iDznZUJmhiUVFr7Qe+y+AMAAAALYWVvbi1sZWRnZXIAAAAAAAAABnNoYTUxMgAAARQAAAAM\
cnNhLXNoYTItNTEyAAABAMObqxM3aSUaCyYV9dFCvdZHU97BlBMf9WA8WSFBmCso6mTiUkkUoMy+ERW6d2Pfxja8\
Z8UaNIMMHiq7Tq8mMGGVsTYmyjo8XhtF7t0EiPgkkEXrB4B5iAFv6pBPl1MkyEKVpjhw2hDZfFtE3kPX3hY3zUdU\
AfEnFLQzwTjIHmOfuHCJJK1+mDz/VqG2PzpYwXiZSfdElEshbLli91LAfBU29PcNKCGDjnh9uwEfsRnRHLKxicN8\
4VzUyDii+4Ydb3uIIwnHahublPikq5tO5bvNZP3Qy1Ss6vqHeI0J7vA+gJeHscl7sOmjBSqjdKQdMA02I1l+hCM9\
+qh6mzkxvJs=";
/// `openssl dgst -sha256` of [`SAMPLE`] with PSS and a salt of 32 bytes.
const PSS: &str = "\
XDlyPFuKS7f/VcfV4ySbD2iOyzKHI34qX+Xvr7Rf0UD3sIRWvEg37k5GlPM9Jwx9PMh39ur8EANks5djamIsosGP\
pdwPyBUooolk3OmalsDOIiHH4tHjcjpDsL10DMjOKYW1GKHl84KLH8c2OQqoWveeZWrbPGnL50asivSaoO2KRcS4\
AFKdVXPrES64MzSdItDMdySCZXzt4aQaiy+o6zNFP/Ha8OhC+Ns5m+2EhnG51t2+5YixWAisbpFdAS9cUSR2+s43\
t55/4jy4yEU86QJ1dmY6werf0mTDjUEQIWEGUmgmbqSULoQu197/dDKAbNmYT4/plzPwe1czUdicSw==";
const PRINTS: [&str; 3] = [
    "SHA256:/at5AyPX4asczpQk3F/34pLn/9uXBGE4ErQBVdsamwA",
    "SHA256:/u54r1PuY3/JYk2lZAOVE0QY6e/nzu7eXkYc259dVIs",
    "SHA256:3dnordN7oT6r12/ER/NxLd6GwrcrA7ChIYM4tEvueSg",
];

fn unhex(text: &str) -> Vec<u8> {
    let digit = |b: u8| (b as char).to_digit(16).unwrap() as u8;
    let two = text.as_bytes().chunks(2);
    two.map(|two| digit(two[0]) << 4 | digit(two[1])).collect()
}

/// `ssh-ed25519 ...` of a raw Ed25519 key.
fn ed(key: &str) -> Public {
    let mut blob = Vec::new();
    put(&mut blob, b"ssh-ed25519");
    put(&mut blob, &unhex(key));
    Public::parse(&format!("ssh-ed25519 {}", to_base64(&blob))).unwrap()
}

/// Base64 of a JSON Web Key.
fn web(text: &str) -> Vec<u8> {
    let mut text = text.replace('-', "+").replace('_', "/");
    while !text.len().is_multiple_of(4) {
        text.push('=');
    }
    base64(&text).unwrap()
}

fn sample() -> Vec<u8> {
    message(Purpose::Statement, SAMPLE)
}

/// RFC 8032, 7.1, tests 2 and 3.
#[test]
fn a_signature_for_one_purpose_is_none_for_another() {
    let all = [Purpose::Statement, Purpose::Record, Purpose::Command];
    // The key's own process is told the purpose by its name.
    assert!(all.iter().all(|p| Purpose::parse(p.name()) == Some(*p)));
    let texts: std::collections::BTreeSet<_> = all.iter().map(|p| message(*p, "{}")).collect();
    assert_eq!(texts.len(), 3);
    assert!(texts.contains(&b"aeon-command/1\n{}"[..]));
}

#[test]
fn ed25519_fits_its_published_vectors() {
    for (key, message, sig) in [
        (
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            "72",
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da\
             085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        ),
        (
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
            "af82",
            "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac\
             18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
        ),
    ] {
        let (key, message) = (ed(key), unhex(message));
        let mut sig = unhex(sig);
        assert_eq!(
            verify(&key, &message, &write(Method::Ed25519, &sig)),
            Ok(())
        );
        sig[0] ^= 1;
        assert_eq!(
            verify(&key, &message, &write(Method::Ed25519, &sig)).unwrap_err(),
            "the signature does not fit"
        );
    }
}

/// RFC 6979, A.2.5, SHA-256.
#[test]
fn p256_fits_its_published_vectors() {
    let point = "0460FED4BA255A9D31C961EB74C6356D68C049B8923B61FA6CE669622E60F29FB6\
                 7903FE1008B8BC99A41AE9E95628BC64F2F1B20C2D7E9F5177A3C294D4462299";
    let mut blob = Vec::new();
    for part in [b"ecdsa-sha2-nistp256", &b"nistp256"[..], &unhex(point)] {
        put(&mut blob, part);
    }
    let key = Public::parse(&format!("ecdsa-sha2-nistp256 {}", to_base64(&blob))).unwrap();
    for (message, sig) in [
        (
            "sample",
            "EFD48B2AACB6A8FD1140DD9CD45E81D69D2C877B56AAF991C34D0EA84EAF3716\
             F7CB1C942D657C41D436C7A1B6E29F65F3E900DBB9AFF4064DC4AB2F843ACDA8",
        ),
        (
            "test",
            "F1ABB023518351CD71D881567B1EA663ED3EFCF6C5132B354F28D3B0B7D38367\
             019F4113742A2B14BD25926B49C649155F267E60D3814B4C0CC84250E46F0083",
        ),
    ] {
        let sig = write(Method::P256, &unhex(sig));
        assert_eq!(verify(&key, message.as_bytes(), &sig), Ok(()));
        assert!(verify(&key, b"another", &sig).is_err());
    }
}

/// RFC 7515, A.2: RSA PKCS#1 v1.5 with SHA-256 and 2048 bits.
#[test]
fn rsa_pkcs1_fits_its_published_vector() {
    let n = "ofgWCuLjybRlzo0tZWJjNiuSfb4p4fAkd_wWJcyQoTbji9k0l8W26mPddxHmfHQp-Vaw-4qPCJrcS2mJPMEz\
             P1Pt0Bm4d4QlL-yRT-SFd2lZS-pCgNMsD1W_YpRPEwOWvG6b32690r2jZ47soMZo9wGzjb_7OMg0LOL-bSf6\
             3kpaSHSXndS5z5rexMdbBYUsLA9e-KXBdQOS-UTo7WTBEMa2R2CapHg665xsmtdVMTBQY4uDZlxvb3qCo5Zw\
             Kh9kG4LT6_I5IhlJH7aGhyxXFvUK-DWNmoudF8NAco9_h9iaGNj8q2ethFkMLs91kzk2PAcDTW9gb54h4FRW\
             yuXpoQ";
    let message = "eyJhbGciOiJSUzI1NiJ9.eyJpc3MiOiJqb2UiLA0KICJleHAiOjEzMDA4MTkzODAsDQogImh0dHA6\
                   Ly9leGFtcGxlLmNvbS9pc19yb290Ijp0cnVlfQ";
    let sig = "cC4hiUPoj9Eetdgtv3hF80EGrhuB__dzERat0XF9g2VtQgr9PJbu3XOiZj5RZmh7AAuHIm4Bh-0Qc_lF5Y\
               Kt_O8W2Fp5jujGbds9uJdbF9CUAr7t1dnZcAcQjbKBYNX4BAynRFdiuB--f_nZLgrnbyTyWzO75vRK5h6x\
               BArLIARNPvkSjtQBMHlb1L07Qe7K0GarZRmB_eSN9383LcOLn6_dO--xi12jzDwusC-eOkHWEsqtFZESc6\
               BfI7noOPqvhJ1phCnvWh6IeYI2w9QOYEUipUTI8np6LbgGY9Fs98rqVt5AXLIhWkWywlVmtVrBp0igcN_I\
               oypGlUPQGe77Rw";
    let key = Public::rsa(&web(n), &[1, 0, 1]).unwrap();
    let sig = web(sig);
    let fits = |method, message: &str| verify(&key, message.as_bytes(), &write(method, &sig));
    assert_eq!(fits(Method::RsaPkcs1, message), Ok(()));
    assert!(fits(Method::RsaPkcs1, &message[1..]).is_err());
    assert!(fits(Method::RsaPss, message).is_err());
}

#[test]
fn signatures_of_openssl_and_ssh_keygen_are_good() {
    let key = Public::parse(SSH_RSA).unwrap();
    let pss = format!("{} {PSS}", Method::RsaPss.name());
    assert_eq!(verify(&key, &sample(), &pss), Ok(()));
    assert!(verify(&key, b"another", &pss).is_err());
    for ((line, sig), print) in [
        (SSH_ED25519, BY_ED25519),
        (SSH_P256, BY_P256),
        (SSH_RSA, BY_RSA),
    ]
    .into_iter()
    .zip(PRINTS)
    {
        let key = Public::parse(&format!("# mine\n\n{line} me@here\n")).unwrap();
        assert_eq!((key.line(), key.fingerprint()), (line.into(), print.into()));
        let bytes = base64(sig).unwrap();
        let check =
            |bytes: &[u8], message: &[u8]| verify(&key, message, &write(Method::Ssh, bytes));
        assert_eq!(check(&bytes, &sample()), Ok(()), "{line}");
        assert!(check(&bytes, &message(Purpose::Record, SAMPLE)).is_err());
        // Cut or changed at any place it is refused, and ends nothing.
        for i in 0..bytes.len() {
            assert!(check(&bytes[..i], &sample()).is_err(), "{i}");
            let mut wrong = bytes.clone();
            wrong[i] ^= 1;
            assert!(check(&wrong, &sample()).is_err(), "{i}");
        }
        for other in [SSH_ED25519, SSH_P256, SSH_RSA] {
            if other != line {
                let other = Public::parse(other).unwrap();
                assert!(verify(&other, &sample(), &write(Method::Ssh, &bytes)).is_err());
            }
        }
    }
}

#[test]
fn an_unknown_method_is_refused_and_so_is_sha1() {
    let key = Public::parse(SSH_RSA).unwrap();
    for sig in [
        "",
        "x",
        "md5 AAAA",
        "ed448 AAAA",
        "\u{1b}[2J AAAA",
        "rsa-pkcs1-sha1 AAAA",
    ] {
        let why = verify(&key, b"", sig).unwrap_err();
        assert!(why.contains("unknown") && !why.contains('\u{1b}'), "{why}");
    }
    let why = verify(&key, b"", "ed25519 AAAA").unwrap_err();
    assert_eq!(why, "the signature was made with another kind of key");
    let why = verify(&key, b"", "rsa-pss-sha256 A").unwrap_err();
    assert_eq!(why, "the signature is damaged");
    // What an agent gives that knows only the old way of RSA.
    let mut old = Vec::new();
    put(&mut old, b"ssh-rsa");
    put(&mut old, &[1; 256]);
    let old = write(Method::Ssh, &ssh_wrap(&key, &old));
    let why = verify(&key, &sample(), &old).unwrap_err();
    assert_eq!(why, "the signature uses SHA-1, which is refused");
}

#[test]
fn a_wrong_public_key_is_refused_with_the_reason() {
    let refused = |text: &str| Public::parse(text).unwrap_err();
    for text in [
        "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\n-----END OPENSSH PRIVATE KEY-----",
        "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEI\n",
        "-----BEGIN RSA PRIVATE KEY-----\n",
    ] {
        let why = refused(text);
        assert!(why.starts_with("this is a private key"), "{why}");
        assert!(!why.contains("b3Bl") && !why.contains("MC4C"));
    }
    assert!(refused(SSH_SHORT).contains("this one has 1024"));
    assert!(refused("ssh-dss AAAAB3NzaC1kc3M=").contains("not known here"));
    assert!(refused("").contains("expected one public key"));
    assert!(refused(&format!("{SSH_ED25519}\n{SSH_P256}")).contains("expected one"));
    assert!(refused(&SSH_ED25519.replace("ssh-ed25519", "ssh-rsa")).contains("damaged"));
    assert!(refused(&SSH_ED25519[..60]).contains("damaged"));
    // A key that any signature fits.
    let mut weak = Vec::new();
    put(&mut weak, b"ssh-ed25519");
    put(&mut weak, &[&[1][..], &[0; 31]].concat());
    let weak = refused(&format!("ssh-ed25519 {}", to_base64(&weak)));
    assert!(weak.contains("fits any signature"));
}

#[test]
fn base64_has_one_way_to_write_bytes() {
    for (bytes, text) in [("f", "Zg=="), ("fo", "Zm8="), ("foobar", "Zm9vYmFy")] {
        assert_eq!(to_base64(bytes.as_bytes()), text);
        assert_eq!(base64(text).unwrap(), bytes.as_bytes());
    }
    for wrong in ["", "Zg", "Zh==", "Zg==Zg==", "Zm9v\n", "Zm9*", "===="] {
        assert_eq!(base64(wrong), None, "{wrong:?}");
    }
}

/// RFC 7914, 11: PBKDF2-HMAC-SHA-256, the first block.
#[test]
fn a_passphrase_is_stretched_as_published() {
    let first = |p: &str, s: &str, n| pbkdf2(p.as_bytes(), s.as_bytes(), n).to_vec();
    assert_eq!(
        first("passwd", "salt", 1),
        unhex("55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc")
    );
    assert_eq!(
        first("Password", "NaCl", 80_000),
        unhex("4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56")
    );
    let seed = Zeroizing::new([7; 32]);
    let word = pbkdf2(b"open", b"salt", 2);
    let kept = masked(&seed, &word);
    assert_ne!(kept, seed);
    assert_eq!(masked(&kept, &word), seed);
}

/// A person who types what a test says, and what they were asked.
#[derive(Default)]
struct Typed {
    says: Mutex<Vec<&'static str>>,
    asked: Mutex<Vec<String>>,
}

impl Typed {
    fn say(&self, words: &[&'static str]) {
        *self.says.lock().unwrap() = words.iter().rev().copied().collect();
    }
}

impl Ask for Typed {
    fn passphrase(&self, title: &str) -> Result<Zeroizing<String>, String> {
        self.asked.lock().unwrap().push(title.to_owned());
        let said = self.says.lock().unwrap().pop();
        said.map(|s| Zeroizing::new(s.to_owned()))
            .ok_or_else(|| "not signed".into())
    }
}

fn keeper<'a>(root: &Path, ask: &'a Typed) -> Keeper<'a> {
    Keeper {
        dir: super::keys::folder(root),
        ask,
        rounds: 2,
        chip: &super::chip::Nowhere,
        #[cfg(windows)]
        account: &super::fake::ACCOUNT,
    }
}

fn make(keeper: &Keeper, asks: bool) -> (Public, Value) {
    let first = json!({"event": "identity", "kind": "machine", "name": "m"});
    let request =
        json!({"op": "make", "who": "m", "asks": asks, "passphrase": true, "first": first});
    let mut made = keeper.answer(&request).unwrap();
    let first = made["first"].take();
    let key = Public::parse(first["key"].as_str().unwrap()).unwrap();
    assert_eq!(first["signer"], key.fingerprint());
    let text = crate::identity::statement(first.as_object().unwrap());
    let message = message(Purpose::Statement, &text);
    assert_eq!(
        verify(&key, &message, first["sig"].as_str().unwrap()),
        Ok(())
    );
    (key, first)
}

fn sign(keeper: &Keeper, key: &Public, text: &str) -> Result<String, String> {
    let items = [json!({"purpose": "statement", "text": text})];
    let answer = keeper.answer(&json!({"op": "sign", "key": key.line(), "items": items}))?;
    Ok(answer["signatures"][0].as_str().unwrap().to_owned())
}

/// What the file of a key says.
fn kept(keeper: &Keeper, key: &Public) -> Value {
    let file = keeper.dir.join(super::keys::stem(key) + ".key");
    serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
}

fn field(kept: &Value, name: &str) -> Vec<u8> {
    base64(kept[name].as_str().unwrap()).unwrap()
}

/// What the passphrase encrypted, out of a person's file.
fn inner(kept: &Value) -> Zeroizing<[u8; 32]> {
    let secret = field(kept, "secret");
    #[cfg(windows)]
    let secret = super::windows::Account::unprotect(&super::fake::ACCOUNT, &secret, None).unwrap();
    Zeroizing::new(secret[..].try_into().unwrap())
}

/// The bytes of a private key in the ways somebody could print them.
fn ways(seed: &[u8]) -> Vec<Vec<u8>> {
    let hex: String = seed.iter().map(|b| format!("{b:02x}")).collect();
    vec![
        seed.to_vec(),
        hex.to_ascii_uppercase().into_bytes(),
        hex.into_bytes(),
        to_base64(seed).trim_end_matches('=').as_bytes().to_vec(),
    ]
}

fn has(text: &[u8], part: &[u8]) -> bool {
    text.windows(part.len()).any(|w| w == part)
}

#[test]
fn a_software_key_signs_and_never_comes_out() {
    let root = crate::scratch::test_dir("sign-keeper");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask);
    ask.say(&["long enough", "long enough"]);
    let (person, first) = make(&keeper, true);
    let (machine, _) = make(&keeper, false);
    assert_eq!(first["kind"], "machine");

    ask.say(&["long enough"]);
    let statement = r#"{"event":"strike","run_id":"r1","reason":"no net"}"#;
    let sig = sign(&keeper, &person, statement).unwrap();
    let signed = message(Purpose::Statement, statement);
    assert_eq!(verify(&person, &signed, &sig), Ok(()));
    let asked = ask.asked.lock().unwrap().pop().unwrap();
    assert_eq!(
        asked,
        format!(
            "Key of m, {} (software key). Sign: leave the run out of the figures {statement}",
            person.fingerprint()
        )
    );
    // It asks each time, and only the right word opens it.
    ask.say(&["long enouGh"]);
    assert_eq!(
        sign(&keeper, &person, statement).unwrap_err(),
        "that is not the passphrase"
    );
    assert_eq!(sign(&keeper, &person, statement).unwrap_err(), "not signed");
    ask.asked.lock().unwrap().clear();
    assert!(sign(&keeper, &machine, statement).is_ok());
    assert!(ask.asked.lock().unwrap().is_empty());

    // The private key is in no answer to any request, in no file but its
    // own, and there not in the open.
    let file = |key: &Public| keeper.dir.join(super::keys::stem(key) + ".key");
    let kept = kept(&keeper, &person);
    let word = pbkdf2(b"long enough", &field(&kept, "salt"), 2);
    let seed = masked(&inner(&kept), &word);
    let secret = ed25519_dalek::SigningKey::from_bytes(&seed);
    assert_eq!(Public::Ed25519(secret.verifying_key()), person);
    let mut said = Vec::new();
    for op in [
        "make", "sign", "withdraw", "public", "private", "export", "read", "open", "secret", "",
    ] {
        for key in [&person, &machine] {
            if op == "withdraw" {
                continue;
            }
            ask.say(&["long enough", "long enough"]);
            let request = json!({"op": op, "key": key.line(), "who": "x", "asks": true,
                "passphrase": true, "first": {}, "items": [{"purpose": "record", "text": "x"}]});
            let answer = keeper.answer(&request);
            assert_eq!(answer.is_ok(), matches!(op, "make" | "sign"), "{op}");
            said.push(format!("{answer:?}"));
        }
    }
    let texts = fs::read_dir(&keeper.dir).unwrap();
    let texts = texts.map(|e| fs::read(e.unwrap().path()).unwrap());
    for text in texts.chain(said.into_iter().map(String::into_bytes)) {
        for way in ways(&seed[..]) {
            assert!(!has(&text, &way));
        }
    }
    // Withdrawn, it is gone.
    let request = json!({"op": "withdraw", "key": person.line()});
    keeper.answer(&request).unwrap();
    assert!(!file(&person).exists());
    assert!(sign(&keeper, &person, statement).is_err());
}

/// Without a chip Aeon itself asks, on every system: no new key needs the
/// prompt that Windows removes.
#[test]
fn a_persons_new_software_key_has_a_passphrase() {
    let root = crate::scratch::test_dir("sign-person");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask);
    let request = json!({"op": "make", "who": "Ana", "asks": true, "passphrase": false,
        "first": {"kind": "person", "name": "Ana"}});
    ask.say(&["long enough", "long enough"]);
    let made = keeper.answer(&request).unwrap();
    assert_eq!(made["first"]["keeping"], "software");
    let asked = std::mem::take(&mut *ask.asked.lock().unwrap());
    assert_eq!(asked[0], "New passphrase for the signing key of Ana");
    let key = Public::parse(made["first"]["key"].as_str().unwrap()).unwrap();
    // The key's file says how it is encrypted, the note that Aeon asks.
    let kept = kept(&keeper, &key);
    let mut named: Vec<_> = kept.as_object().unwrap().keys().collect();
    named.sort();
    assert_eq!(named, ["guard", "public", "rounds", "salt", "secret", "v"]);
    assert_eq!((&kept["v"], &kept["rounds"]), (&json!(1), &json!(2)));
    assert_eq!(field(&kept, "salt").len(), 16);
    match cfg!(windows) {
        true => assert_eq!(kept["guard"], "account-passphrase"),
        false => {
            assert_eq!(kept["guard"], "passphrase");
            assert_eq!(field(&kept, "secret").len(), 32);
        }
    }
    let note = keeper.dir.join(super::keys::stem(&key) + ".json");
    let note: Value = serde_json::from_slice(&fs::read(note).unwrap()).unwrap();
    assert_eq!(note["guard"], "passphrase");
    assert_eq!(super::keys::ending(&keeper.dir), []);
    ask.say(&["long enough"]);
    sign(&keeper, &key, "{}").unwrap();
    // Nobody types: no key is made another way.
    assert_eq!(keeper.answer(&request).unwrap_err(), "not signed");
    assert_eq!(fs::read_dir(&keeper.dir).unwrap().count(), 2);
}

/// A folder that was copied or restored lets others in on Windows, and with a
/// key's file they could try passphrases.
#[cfg(windows)]
#[test]
fn a_new_key_is_kept_from_others_in_any_folder() {
    let root = crate::scratch::test_dir("sign-open-folder");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask);
    let everyone = "D:P(A;OICI;FA;;;WD)";
    super::windows::dir_with_rights(&keeper.dir, everyone).unwrap();
    ask.say(&["long enough", "long enough"]);
    let (key, _) = make(&keeper, true);
    let stem = super::keys::stem(&key);
    let others = |end: &str| {
        let file = fs::File::open(keeper.dir.join(stem.clone() + end)).unwrap();
        super::windows::others_may_read(&file).unwrap()
    };
    assert!(others(".json"), "the folder lets others in");
    assert!(!others(".key"));
}

/// The key of the files that an older Aeon made: 32 times 7.
const OLDER: &str = "\
ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOpKbGPinFIKvvVQexMuxfmVR3auvr57kkIe6mkURtIs";

/// Put in the file of [`OLDER`], which nobody but the account may read.
fn older(keeper: &Keeper, text: &str) -> Public {
    super::keeper::private_folder(&keeper.dir).unwrap();
    let key = Public::parse(OLDER).unwrap();
    let path = keeper.dir.join(super::keys::stem(&key) + ".key");
    let _ = fs::remove_file(&path);
    let mut open = super::private_new(&path).unwrap();
    std::io::Write::write_all(&mut open, text.as_bytes()).unwrap();
    key
}

/// The passphrase alone, on every system: "long enough".
const BY_PASSPHRASE: &str = r#"{"guard":"passphrase","public":"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOpKbGPinFIKvvVQexMuxfmVR3auvr57kkIe6mkURtIs","rounds":2,"salt":"AAECAwQFBgcICQoLDA0ODw==","secret":"5h4M21FEHmwjk0M36IRJ6dxYZCwg/t0IHi+MH2x7rNs=","v":1}"#;

/// What was made once opens for good. These texts are what stood in the files.
#[test]
fn the_older_files_of_keys_still_open() {
    let root = crate::scratch::test_dir("sign-older");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask);
    ask.say(&["long enough"]);
    let key = older(&keeper, BY_PASSPHRASE);
    let sig = sign(&keeper, &key, "{}").unwrap();
    let signed = message(Purpose::Statement, "{}");
    assert_eq!(verify(&key, &signed, &sig), Ok(()));
    assert_eq!(ask.asked.lock().unwrap().len(), 1);
    // Without a question: encrypted for the account on Windows, else as it is.
    #[cfg(windows)]
    let (guard, secret) = ("account", super::fake::ACCOUNT.locked(&[7; 32], false));
    #[cfg(not(windows))]
    let (guard, secret) = ("file", [7; 32]);
    let plain = json!({"guard": guard, "public": OLDER, "secret": to_base64(&secret), "v": 1});
    older(&keeper, &plain.to_string());
    assert_eq!(sign(&keeper, &key, "{}").unwrap(), sig);
    assert_eq!(ask.asked.lock().unwrap().len(), 1);
}

/// As an older Aeon does with a key that a newer one made, and Linux with one
/// of Windows: it does not take that for a wrong passphrase.
#[test]
fn a_key_that_is_kept_in_an_unknown_way_is_refused_before_anybody_types() {
    let root = crate::scratch::test_dir("sign-unknown");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask);
    let mut ways = vec!["later", ""];
    if cfg!(not(windows)) {
        ways.extend(["account-passphrase", "account", "prompt"]);
    }
    for way in ways {
        let guard = format!(r#""guard":"{way}""#);
        let text = BY_PASSPHRASE.replace(r#""guard":"passphrase""#, &guard);
        ask.say(&["long enough"]);
        let key = older(&keeper, &text);
        assert_eq!(
            sign(&keeper, &key, "{}").unwrap_err(),
            "this system does not know how the key is kept"
        );
    }
    assert!(ask.asked.lock().unwrap().is_empty());
}

/// A copied file is worth nothing elsewhere, whoever knows the passphrase:
/// there is nothing in it to try one on.
#[cfg(windows)]
#[test]
fn a_persons_key_opens_only_in_the_account_that_made_it() {
    let root = crate::scratch::test_dir("sign-account");
    let ask = Typed::default();
    let here = keeper(&root, &ask);
    ask.say(&["long enough", "long enough"]);
    let (key, _) = make(&here, true);
    let file = kept(&here, &key);
    let text = file.to_string();
    let word = pbkdf2(b"long enough", &field(&file, "salt"), 2);
    let masked_key = inner(&file);
    for hidden in [&masked_key, &masked(&masked_key, &word)] {
        for way in ways(&hidden[..]) {
            assert!(!has(text.as_bytes(), &way) && !has(&field(&file, "secret"), &way));
        }
    }

    let other = super::fake::Account {
        number: 1,
        ..Default::default()
    };
    let there = Keeper {
        account: &other,
        ..keeper(&root, &ask)
    };
    ask.asked.lock().unwrap().clear();
    ask.say(&["long enough"]);
    let why = sign(&there, &key, "{}").unwrap_err();
    assert!(
        why.starts_with("Windows did not open the key: another account's. This key opens only in")
            && why.contains("Only if that account is gone: the administrator")
            && why.contains("aeon identity recover --file FILE"),
        "{why}"
    );
    // Nor when the file says that it has a passphrase alone.
    let path = here.dir.join(super::keys::stem(&key) + ".key");
    let mut changed = file.clone();
    changed["guard"] = "passphrase".into();
    fs::write(&path, changed.to_string()).unwrap();
    assert_eq!(
        sign(&there, &key, "{}").unwrap_err(),
        "the key's file is damaged"
    );
    assert!(ask.asked.lock().unwrap().is_empty(), "nobody types for it");

    // At home it asks as ever, and says a damaged file before that.
    changed = file.clone();
    changed["rounds"] = 0.into();
    fs::write(&path, changed.to_string()).unwrap();
    assert!(sign(&here, &key, "{}").unwrap_err().contains("damaged"));
    assert!(ask.asked.lock().unwrap().is_empty());
    fs::write(&path, text).unwrap();
    ask.say(&["long enouGh"]);
    assert_eq!(
        sign(&here, &key, "{}").unwrap_err(),
        "that is not the passphrase"
    );
    ask.say(&["long enough"]);
    let sig = sign(&here, &key, "{}").unwrap();
    assert_eq!(
        verify(&key, &message(Purpose::Statement, "{}"), &sig),
        Ok(())
    );
    // It can be deleted where it does not open.
    let request = json!({"op": "withdraw", "key": key.line()});
    there.answer(&request).unwrap();
    assert!(!path.exists());
}

/// Neither a file nor a note is left of a key that Windows does not encrypt,
/// or does not give back as it was.
#[cfg(windows)]
#[test]
fn no_key_is_half_made_when_the_account_can_not_encrypt_it() {
    let root = crate::scratch::test_dir("sign-no-account");
    let ask = Typed::default();
    let refuses = super::fake::Account {
        refuses: Some("Windows did not encrypt it"),
        ..Default::default()
    };
    let spoils = super::fake::Account {
        spoils: true,
        ..Default::default()
    };
    for (account, says) in [
        (&refuses, "Windows did not encrypt it. No key was made"),
        (
            &spoils,
            "Windows gave back another key than it got. No key was made",
        ),
    ] {
        let keeper = Keeper {
            account,
            ..keeper(&root, &ask)
        };
        for asks in [true, false] {
            ask.say(&["long enough", "long enough"]);
            let request = json!({"op": "make", "who": "Ana", "asks": asks,
                "passphrase": true, "first": {"name": "Ana"}});
            assert_eq!(keeper.answer(&request).unwrap_err(), says);
            assert_eq!(fs::read_dir(&keeper.dir).unwrap().count(), 0);
        }
    }
}

/// The recovery keys, of a person and of the ledger, have a passphrase alone:
/// they are for the day when the account is gone.
#[cfg(windows)]
#[test]
fn a_recovery_key_opens_in_another_account() {
    let root = crate::scratch::test_dir("sign-recovery-elsewhere");
    let away = crate::scratch::test_dir("sign-recovery-elsewhere-stick");
    let ask = Typed::default();
    let here = keeper(&root, &ask);
    super::keeper::private_folder(&here.dir).unwrap();
    let make = |op: &str| {
        ask.say(&["long enough", "long enough"]);
        let file = away.join(op);
        let request = json!({"op": op, "who": "Ana", "file": file.to_str()});
        (here.answer(&request).unwrap(), file)
    };
    let (person, persons) = make("recovery");
    let (ledger, ledgers) = make("reader-recovery");
    let other = super::fake::Account {
        number: 1,
        refuses: Some("not here"),
        ..Default::default()
    };
    let there = Keeper {
        account: &other,
        ..keeper(&root, &ask)
    };
    ask.say(&["long enough"]);
    let text = r#"{"event":"identity","name":"Ana","op":"recover"}"#;
    let request = json!({"op": "recover", "file": persons.to_str(), "key": person["key"],
        "text": text});
    let made = there.answer(&request).unwrap();
    let key = Public::parse(person["key"].as_str().unwrap()).unwrap();
    let signed = message(Purpose::Statement, text);
    assert_eq!(
        verify(&key, &signed, made["signature"].as_str().unwrap()),
        Ok(())
    );
    let public = seal::Public::parse(ledger["reader"].as_str().unwrap()).unwrap();
    let mine = seal::Private::new().unwrap();
    let (one, _) = set(&[mine.public()], &public);
    ask.say(&["long enough"]);
    let request = json!({"op": "reader-recover", "file": ledgers.to_str(), "set": one,
        "to": mine.public().line()});
    there.answer(&request).unwrap();
}

/// The files of a key as an older Aeon made them on Windows, with a prompt.
fn prompted(keeper: &Keeper, who: &str, secret: &[u8]) -> Public {
    let key = Public::parse(OLDER).unwrap();
    super::keeper::private_folder(&keeper.dir).unwrap();
    let file = json!({"v": 1, "guard": "prompt", "secret": to_base64(secret),
        "public": key.line()});
    let note = json!({"v": 1, "who": who, "asks": true, "guard": "prompt",
        "keeping": "software", "label": null, "kind": "person", "public": key.line()});
    for (end, text) in [(".key", file), (".json", note)] {
        let path = keeper.dir.join(super::keys::stem(&key) + end);
        let mut open = super::private_new(&path).unwrap();
        std::io::Write::write_all(&mut open, text.to_string().as_bytes()).unwrap();
    }
    key
}

/// On every system, as Linux may look at a folder of Windows.
#[test]
fn only_keys_with_the_prompt_of_windows_have_to_be_moved() {
    let root = crate::scratch::test_dir("sign-ending");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask);
    assert_eq!(super::keys::ending(&keeper.dir), []);
    ask.say(&["long enough", "long enough"]);
    make(&keeper, true);
    make(&keeper, false);
    assert_eq!(super::keys::ending(&keeper.dir), []);
    fs::write(keeper.dir.join("0.json"), "{").unwrap();
    let old = prompted(&keeper, "Ana", b"x");
    let named = [("Ana".to_owned(), old.clone())];
    assert_eq!(super::keys::ending(&keeper.dir), named);
    // Its note alone is no key.
    fs::remove_file(keeper.dir.join(super::keys::stem(&old) + ".key")).unwrap();
    assert_eq!(super::keys::ending(&keeper.dir), []);
}

/// Until Windows removes the prompt an older key signs with it, and so can
/// name the one that takes its place.
#[cfg(windows)]
#[test]
fn a_key_with_the_prompt_of_windows_signs_until_that_is_gone() {
    let root = crate::scratch::test_dir("sign-prompt");
    let ask = Typed::default();
    let account = super::fake::Account::default();
    let keeper = Keeper {
        account: &account,
        ..keeper(&root, &ask)
    };
    let secret = account.locked(&[7; 32], true);
    let key = prompted(&keeper, "Ana", &secret);
    let text = r#"{"event":"identity","op":"rotate"}"#;
    let sig = sign(&keeper, &key, text).unwrap();
    let signed = message(Purpose::Statement, text);
    assert_eq!(verify(&key, &signed, &sig), Ok(()));
    let asked = std::mem::take(&mut *account.asked.lock().unwrap());
    let says = format!(
        "Key of Ana, {} (software key). Sign: rotate the key {text}",
        key.fingerprint()
    );
    assert_eq!(asked, [says]);
    assert!(ask.asked.lock().unwrap().is_empty());
    // A no is a no. Anything else may be the prompt that is gone.
    *account.fails.lock().unwrap() = Some(super::windows::SAID_NO.into());
    assert_eq!(sign(&keeper, &key, text).unwrap_err(), "not signed");
    *account.fails.lock().unwrap() = Some("Windows did not open the key: gone".into());
    let why = sign(&keeper, &key, text).unwrap_err();
    assert!(
        why.starts_with("Windows did not open the key: gone. This key needs a prompt that")
            && why.contains("aeon identity rotate NAME")
            && why.contains("aeon identity recover --file FILE"),
        "{why}"
    );
}

/// The recovery key is in the one file that was named, not in the state dir,
/// and signs one kind of statement only.
#[test]
fn a_recovery_key_is_in_its_file_alone_and_names_only_a_new_key() {
    let root = crate::scratch::test_dir("sign-recovery");
    let away = crate::scratch::test_dir("sign-recovery-stick");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask);
    ask.say(&["long enough", "long enough"]);
    let (person, _) = make(&keeper, true);
    let make = |file: &Path| {
        keeper.answer(&json!({"op": "recovery", "who": "Ana", "file": file.to_str()}))
    };
    // Not beside what it is for, not over a file, not without a passphrase.
    for inside in [root.join("r"), keeper.dir.join("r"), root.join("keys/../r")] {
        ask.say(&["long enough", "long enough"]);
        let why = make(&inside).unwrap_err();
        assert!(why.contains("does not go into Aeon's own folder"), "{why}");
        assert!(!inside.exists());
    }
    let file = away.join("recovery");
    assert_eq!(
        make(&away.join("no/r")).unwrap_err(),
        "the folder for the recovery key is not there"
    );
    ask.say(&["long enough", "long enouGh"]);
    assert_eq!(
        make(&file).unwrap_err(),
        "the two passphrases are not the same"
    );
    assert!(!file.exists());
    ask.say(&["another word", "another word"]);
    let made = make(&file).unwrap();
    let key = Public::parse(made["key"].as_str().unwrap()).unwrap();
    assert_eq!(made.as_object().unwrap().len(), 1);
    assert!(make(&file).unwrap_err().contains("not overwritten"));

    let sign = |file: &Path, key: &Public, text: &str| {
        let request =
            json!({"op": "recover", "file": file.to_str(), "key": key.line(), "text": text});
        let answer = keeper.answer(&request)?;
        Ok::<_, String>(answer["signature"].as_str().unwrap().to_owned())
    };
    let text = r#"{"event":"identity","name":"Ana","op":"recover"}"#;
    ask.say(&["another word"]);
    let sig = sign(&file, &key, text).unwrap();
    assert_eq!(
        verify(&key, &message(Purpose::Statement, text), &sig),
        Ok(())
    );
    let asked = ask.asked.lock().unwrap().pop().unwrap();
    assert_eq!(
        asked,
        format!(
            "Key of Ana, {} (recovery key). Sign: replace the administrator's lost key {text}",
            key.fingerprint()
        )
    );
    for other in [
        r#"{"event":"strike","run_id":"r","op":"recover"}"#,
        r#"{"event":"identity","op":"vouch"}"#,
        "",
    ] {
        ask.say(&["another word"]);
        let why = sign(&file, &key, other).unwrap_err();
        assert_eq!(why, "a recovery key only names a new key of its person");
    }
    ask.say(&["another w0rd"]);
    assert_eq!(
        sign(&file, &key, text).unwrap_err(),
        "that is not the passphrase"
    );
    let why = sign(&file, &person, text).unwrap_err();
    assert_eq!(
        why,
        "this is not the recovery key that the ledger names now"
    );
    fs::write(away.join("odd"), "{}").unwrap();
    assert_eq!(
        sign(&away.join("odd"), &key, text).unwrap_err(),
        "this file holds no recovery key"
    );

    // Neither the file nor an answer has it in the open.
    let kept = fs::read_to_string(&file).unwrap();
    let fields: Value = serde_json::from_str(&kept).unwrap();
    let field = |k: &str| base64(fields[k].as_str().unwrap()).unwrap();
    let mut seed = Zeroizing::new([0; 32]);
    seed.copy_from_slice(&field("secret"));
    let seed = masked(&seed, &pbkdf2(b"another word", &field("salt"), 2));
    let secret = ed25519_dalek::SigningKey::from_bytes(&seed);
    assert_eq!(Public::Ed25519(secret.verifying_key()), key);
    for text in [kept, made.to_string()] {
        for way in ways(&seed[..]) {
            assert!(!has(text.as_bytes(), &way));
        }
    }
    assert_eq!(
        fs::read_dir(&keeper.dir).unwrap().count(),
        2,
        "only the person's"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

/// The set of a made-up ledger with these keys.
fn set(readers: &[seal::Public], recovery: &seal::Public) -> (Set, seal::Private) {
    Set::first(readers, recovery).unwrap()
}

/// Neither an answer nor a file of the state dir shows one of `keys`.
fn unseen(keys: &[&seal::Private], answers: &[Value], folder: &Path) {
    let files = fs::read_dir(folder).into_iter().flatten();
    let mut texts: Vec<_> = files
        .map(|e| fs::read(e.unwrap().path()).unwrap())
        .collect();
    texts.extend(answers.iter().map(|a| a.to_string().into_bytes()));
    for key in keys {
        for way in ways(key.expose()) {
            assert!(!texts.iter().any(|text| has(text, &way)));
        }
    }
}

#[test]
fn the_ledgers_recovery_key_is_in_its_file_alone_and_opens() {
    let root = crate::scratch::test_dir("sign-reader-recovery");
    let away = crate::scratch::test_dir("sign-reader-stick");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask);
    let make = |file: &Path| {
        ask.say(&["long enough", "long enough"]);
        keeper.answer(&json!({"op": "reader-recovery", "file": file.to_str()}))
    };
    fs::create_dir(&keeper.dir).unwrap();
    let why = make(&root.join("r")).unwrap_err();
    assert!(why.contains("does not go into Aeon's own folder"), "{why}");
    let file = away.join("recovery");
    let made = make(&file).unwrap();
    assert!(make(&file).unwrap_err().contains("not overwritten"));
    let public = seal::Public::parse(made["reader"].as_str().unwrap()).unwrap();
    let [reader, mine] = [(); 2].map(|()| seal::Private::new().unwrap());
    let (one, records) = set(&[reader.public()], &public);
    let open = |file: &Path, set: &Set| {
        let request = json!({"op": "reader-recover", "file": file.to_str(), "set": set,
            "to": mine.public().line()});
        keeper.answer(&request)
    };
    ask.asked.lock().unwrap().clear();
    ask.say(&["long enough"]);
    let answer = open(&file, &one).unwrap();
    let asked = ask.asked.lock().unwrap().pop().unwrap();
    let print = public.fingerprint();
    assert_eq!(asked, format!("Recovery key {print}. Open the ledger"));
    let handed = |by: &seal::Private| one.handed(by, answer["key"].as_str().unwrap());
    assert_eq!(handed(&mine).unwrap().public(), records.public());
    // The answer is for the one who asked.
    assert!(handed(&reader).is_err());

    // The key in the file, with the passphrase and only so.
    let kept: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    let field = |k: &str| base64(kept[k].as_str().unwrap()).unwrap();
    let word = pbkdf2(b"long enough", &field("salt"), 2);
    let bound = format!("aeon-ledger-recovery/1\n{}", public.line());
    let key = seal::decrypt(&word, [0; 12], bound.as_bytes(), &field("secret")).unwrap();
    let key = seal::Private::from_bytes(&key).unwrap();
    assert_eq!(key.public(), public);
    unseen(&[&key, &records], &[made, answer], &keeper.dir);
    unseen(&[&key, &records], &[], &away);
    ask.say(&["long enouGh"]);
    let why = open(&file, &one).unwrap_err();
    assert!(why.starts_with("that is not the passphrase"), "{why}");
    let other = away.join("other");
    let mut wrong = kept.clone();
    let mut secret = field("secret");
    secret[0] ^= 1;
    wrong["secret"] = to_base64(&secret).into();
    fs::write(&other, wrong.to_string()).unwrap();
    ask.say(&["long enough"]);
    assert!(open(&other, &one).unwrap_err().contains("was changed"));

    // What can't open is said before anybody is asked.
    ask.asked.lock().unwrap().clear();
    let (foreign, _) = set(&[reader.public()], &mine.public());
    let why = open(&file, &foreign).unwrap_err();
    assert!(why.starts_with("this is not the recovery key"), "{why}");
    let mut much = kept.clone();
    much["rounds"] = u32::MAX.into();
    fs::write(&other, much.to_string()).unwrap();
    assert!(open(&other, &one).unwrap_err().contains("damaged"));
    fs::write(&other, "{}").unwrap();
    let why = open(&other, &one).unwrap_err();
    assert_eq!(why, "this file holds no recovery key of a ledger");
    assert!(ask.asked.lock().unwrap().is_empty());
    // It signs nothing: it is no recovery key of a person.
    let text = r#"{"event":"identity","name":"Ana","op":"recover"}"#;
    let request = json!({"op": "recover", "file": file.to_str(), "key": public.line(),
        "text": text});
    let why = keeper.answer(&request).unwrap_err();
    assert_eq!(why, "this file holds no recovery key");
}

/// Two files with one passphrase have nothing in common.
#[test]
fn every_recovery_file_has_a_salt_of_its_own() {
    let root = crate::scratch::test_dir("sign-reader-salt");
    let ask = Typed::default();
    let state = root.join("state");
    fs::create_dir(&state).unwrap();
    let keeper = keeper(&state, &ask);
    let salts = ["a", "b"].map(|name| {
        ask.say(&["long enough", "long enough"]);
        let file = root.join(name);
        let request = json!({"op": "reader-recovery", "file": file.to_str()});
        keeper.answer(&request).unwrap();
        let kept: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        kept["salt"].as_str().unwrap().to_owned()
    });
    assert_ne!(salts[0], salts[1]);
}

#[cfg(windows)]
#[test]
fn this_computers_reader_key_opens_without_a_question() {
    let root = crate::scratch::test_dir("sign-reader");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask);
    let new = || {
        let made = keeper.answer(&json!({"op": "reader"})).unwrap();
        seal::Public::parse(made["reader"].as_str().unwrap()).unwrap()
    };
    let public = new();
    assert_eq!(new(), public, "one is enough");
    assert_eq!(super::keys::readers(&keeper.dir), [public]);
    let [recovery, mine] = [(); 2].map(|()| seal::Private::new().unwrap());
    let (one, records) = set(&[public], &recovery.public());
    let open = |set: &Set| {
        keeper.answer(
            &json!({"op": "reader-open", "set": set, "reader": public.line(),
            "to": mine.public().line()}),
        )
    };
    let answer = open(&one).unwrap();
    let key = one.handed(&mine, answer["key"].as_str().unwrap()).unwrap();
    assert_eq!(key.public(), records.public());
    assert!(ask.asked.lock().unwrap().is_empty());
    let file = keeper.dir.join(super::keys::reader_stem(&public));
    let own = keeper.reader(&public).unwrap();
    unseen(&[&own, &records], &[answer], &keeper.dir);
    // It opens only what is locked for it.
    let (foreign, _) = set(&[mine.public()], &recovery.public());
    assert!(
        open(&foreign)
            .unwrap_err()
            .contains("not one of the ledger's readers")
    );
    // Another key in its file is noticed, and one that opens is made.
    let path = file.with_extension("key");
    let mut kept: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let other = super::fake::ACCOUNT.locked(mine.expose(), false);
    kept["secret"] = to_base64(&other).into();
    fs::write(&path, kept.to_string()).unwrap();
    assert_eq!(open(&one).unwrap_err(), "the key's file holds another key");
    assert_ne!(new(), public);
}

/// A key file beside the ledger would be copied with it.
#[cfg(not(windows))]
#[test]
fn no_reader_key_is_kept_here_in_the_open() {
    let root = crate::scratch::test_dir("sign-reader");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask);
    let why = keeper.answer(&json!({"op": "reader"})).unwrap_err();
    assert!(why.contains("--key-stdin"), "{why}");
    assert!(!keeper.dir.exists());
    // One that Windows keeps in the same folder is not taken for one of ours.
    fs::create_dir(&keeper.dir).unwrap();
    let key = seal::Private::new().unwrap().public();
    let note = json!({"v": 1, "guard": "account", "public": key.line()});
    let file = keeper.dir.join(super::keys::reader_stem(&key));
    fs::write(file.with_extension("json"), note.to_string()).unwrap();
    assert!(super::keys::readers(&keeper.dir).is_empty());
}

#[test]
fn a_new_passphrase_is_long_and_typed_twice() {
    let root = crate::scratch::test_dir("sign-passphrase");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask);
    let request = json!({"op": "make", "who": "a", "asks": true, "passphrase": true, "first": {}});
    for (words, why) in [
        (&["short"][..], "a passphrase has 8 characters or more"),
        (
            &["long enough", "long enouGh"],
            "the two passphrases are not the same",
        ),
        (&[], "not signed"),
    ] {
        ask.say(words);
        assert_eq!(keeper.answer(&request).unwrap_err(), why);
    }
    assert_eq!(fs::read_dir(&keeper.dir).unwrap().count(), 0);
}

#[test]
fn oversized_passphrases_are_not_silently_shortened() {
    let mut bytes = vec![b'x'; 1025];
    bytes.push(b'\n');
    assert!(super::keeper::typed(&mut bytes.as_slice()).is_err());
}

#[test]
fn a_key_file_cannot_request_unbounded_work() {
    let root = crate::scratch::test_dir("round-limit");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask);
    ask.say(&["long enough", "long enough"]);
    let (key, _) = make(&keeper, true);
    let path = keeper.dir.join(super::keys::stem(&key) + ".key");
    let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    doc["rounds"] = u32::MAX.into();
    fs::write(&path, doc.to_string()).unwrap();
    ask.asked.lock().unwrap().clear();
    assert!(sign(&keeper, &key, "{}").is_err());
    assert!(ask.asked.lock().unwrap().is_empty());
}

#[test]
fn keys_typed_on_the_terminal_are_a_passphrase() {
    let read = |mut keys: &[u8]| super::keeper::typed(&mut keys).map(|t| t.to_string());
    assert_eq!(read(b"ab\x7fc\r").unwrap(), "ac");
    assert_eq!(
        read("a\u{e4}\u{8}b\u{e4}\n".as_bytes()).unwrap(),
        "ab\u{e4}"
    );
    for ended in [&b"ab\x03"[..], b"ab\x1b", b"ab"] {
        assert_eq!(read(ended).unwrap_err(), "not signed");
    }
}

/// Whatever computer runs the tests, they find no chip there.
#[test]
fn no_unit_test_gets_the_computers_chip() {
    let root = crate::scratch::test_dir("sign-no-chip");
    let ask = Typed::default();
    let made = super::keeper::answer(&root, r#"{"op": "chip"}"#, &ask);
    assert_eq!(made["chip"]["state"], "absent");
}

/// Only the keeper opens a private key, and only `main` starts the keeper.
#[test]
fn nothing_else_in_the_program_reaches_a_private_key() {
    fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.to_string_lossy().replace('\\', "/");
            let name = name.rsplit_once("/src/").unwrap().1.to_owned();
            if path.is_dir() {
                sources(&path, out);
            } else if name.ends_with(".rs") && !name.contains("test") && !name.contains("fake") {
                out.push((name, fs::read_to_string(&path).unwrap()));
            }
        }
    }
    let mut all = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut all);
    let who = |word: &str| -> Vec<String> {
        let found = all.iter().filter(|(_, text)| text.contains(word));
        found.map(|(name, _)| name.clone()).collect()
    };
    assert_eq!(who("SigningKey"), ["sign/keeper.rs"]);
    assert_eq!(who("keeper::run("), ["main.rs"]);
    // And only it uses the security chip.
    assert_eq!(who("chip::system()"), ["sign/keeper.rs"]);
    // And only it opens what Windows encrypted for the account.
    assert_eq!(who("windows::Dpapi"), ["sign/keeper.rs"]);
    assert_eq!(who("CryptUnprotectData"), ["sign/windows.rs"]);
    for call in ["NCryptSignHash", "Tbsi_Context_Create"] {
        assert_eq!(who(call), ["sign/ncrypt.rs"]);
    }
    assert_eq!(who(r#""/dev/tpm"#), ["sign/chip.rs"]);
    assert_eq!(who("RsaPrivateKey"), [""; 0]);
    let mut opens = who("+ \".key\"");
    opens.sort();
    // The other one only asks whether the file is there.
    assert_eq!(opens, ["sign/keeper.rs", "sign/keys.rs"]);
}

#[cfg(unix)]
#[test]
fn a_key_that_others_may_read_is_not_used() {
    use std::os::unix::fs::PermissionsExt;
    let root = crate::scratch::test_dir("sign-rights");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask);
    let (key, _) = make(&keeper, false);
    let file = keeper.dir.join(super::keys::stem(&key) + ".key");
    let rights = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((rights(&keeper.dir), rights(&file)), (0o700, 0o600));
    assert!(sign(&keeper, &key, "{}").is_ok());
    for (path, good) in [(&file, 0o600), (&keeper.dir, 0o700)] {
        for wide in [good | 0o040, good | 0o004, good | 0o010] {
            fs::set_permissions(path, fs::Permissions::from_mode(wide)).unwrap();
            let why = sign(&keeper, &key, "{}").unwrap_err();
            assert!(why.starts_with("others may open"), "{why}");
            assert!(keeper.dir != *path || super::keeper::private_folder(path).is_err());
        }
        fs::set_permissions(path, fs::Permissions::from_mode(good)).unwrap();
    }
    assert!(sign(&keeper, &key, "{}").is_ok());
}

/// An agent on the other end of a connection: it answers as OpenSSH's does.
struct Agent {
    secret: ed25519_dalek::SigningKey,
    got: Vec<u8>,
    answer: Vec<u8>,
    no: bool,
}

impl std::io::Write for Agent {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.got.extend(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        use ed25519_dalek::Signer;
        let mut read = Wire(&self.got);
        let body = read.bytes().unwrap();
        assert_eq!(body[0], 13);
        let mut body = Wire(&body[1..]);
        let key = body.bytes().unwrap();
        let data = body.bytes().unwrap();
        let mut made = Vec::new();
        put(&mut made, b"ssh-ed25519");
        put(&mut made, &self.secret.sign(data).to_bytes());
        let mut out = vec![14];
        put(&mut out, &made);
        let known = Public::Ed25519(self.secret.verifying_key()).blob();
        if self.no || key != known {
            out = vec![5];
        }
        put(&mut self.answer, &out);
        Ok(())
    }
}

impl std::io::Read for Agent {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = out.len().min(self.answer.len());
        out[..n].copy_from_slice(&self.answer[..n]);
        self.answer.drain(..n);
        Ok(n)
    }
}

#[test]
fn an_ssh_agent_signs_with_the_persons_own_key() {
    let secret = ed25519_dalek::SigningKey::from_bytes(&[9; 32]);
    let key = Public::Ed25519(secret.verifying_key());
    let ask = |key: &Public, no| {
        let agent = Agent {
            secret: secret.clone(),
            got: Vec::new(),
            answer: Vec::new(),
            no,
        };
        let body = agent::exchange(agent, &agent::request(key, &sample()))?;
        agent::answer(key, &body)
    };
    let made = write(Method::Ssh, &ask(&key, false).unwrap());
    assert_eq!(verify(&key, &sample(), &made), Ok(()));
    assert!(ask(&key, true).unwrap_err().contains("did not sign"));
    let other = Public::parse(SSH_ED25519).unwrap();
    assert!(
        ask(&other, false)
            .unwrap_err()
            .contains("does not have this key")
    );
    // SHA-256 is asked for, not what `ssh-rsa` means by itself.
    let rsa = agent::request(&Public::parse(SSH_RSA).unwrap(), b"x");
    assert!(rsa.ends_with(&[0, 0, 0, 2]));
    for wrong in [&[][..], &[14], &[14, 0, 0, 0, 9, 1], &[99]] {
        assert!(agent::answer(&key, wrong).is_err());
    }
}

/// ssh-keygen that ends at the so-manieth look, or never.
struct Keygen {
    looks: u32,
    ends: Option<(u32, bool)>,
    ended: bool,
}

impl agent::Waited for Keygen {
    fn ended(&mut self) -> std::io::Result<Option<bool>> {
        self.looks += 1;
        let done = self.ends.filter(|(at, _)| self.looks >= *at);
        Ok(done.map(|(_, well)| well))
    }

    fn end(&mut self) {
        self.ended = true;
    }
}

#[test]
fn ssh_keygen_does_not_outlive_the_time_limit() {
    use std::time::{Duration, Instant};
    let soon = || Some(Instant::now() + Duration::from_millis(50));
    let run = |ends, until| {
        let mut keygen = Keygen {
            looks: 0,
            ends,
            ended: false,
        };
        (agent::wait(&mut keygen, until), keygen.ended)
    };
    let (said, ended) = run(None, soon());
    assert!(said.unwrap_err().contains("ssh-add") && ended);
    assert_eq!(run(Some((2, true)), None), (Ok(()), false));
    assert_eq!(run(Some((1, true)), soon()), (Ok(()), false));
    let (said, ended) = run(Some((1, false)), soon());
    assert!(said.unwrap_err().contains("did not sign") && !ended);
}

#[test]
fn ssh_keygen_is_not_begun_after_the_time_limit() {
    use std::time::{Duration, Instant};
    let run = |answer: Option<Result<Vec<u8>, String>>| {
        let (keep, never) = std::sync::mpsc::channel::<()>();
        let agent = move || {
            answer.unwrap_or_else(|| {
                let _ = never.recv();
                Err("late".into())
            })
        };
        let mut begun = false;
        let keygen = || {
            begun = true;
            Ok(vec![2])
        };
        let until = Instant::now() + Duration::from_millis(100);
        let made = agent::first(agent, Some(keygen), Some(until));
        drop(keep);
        (made, begun)
    };
    assert_eq!(run(Some(Ok(vec![1]))), (Ok(vec![1]), false));
    assert_eq!(run(Some(Err("no".into()))), (Ok(vec![2]), true));
    let (made, begun) = run(None);
    assert!(made.unwrap_err().contains("in time") && !begun);
}
