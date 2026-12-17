//! Parity check for the shared redaction vectors.

use rocky_proto::redact::{
    PRIVATE_REDACTION_MARKER, PROMPT_MAX_CHARS, PROMPT_SCAN_BYTES, TOOL_TEXT_SCAN_BYTES,
    bound_prompt, bound_tool_text, redact_secrets_at_boundary, strip_private_tags,
};

#[derive(serde::Deserialize)]
struct Vector {
    name: String,
    input: String,
    may_be_truncated: bool,
    expected: String,
}

fn load_vectors() -> Vec<Vector> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/redaction/vectors.json"
    );
    let raw = std::fs::read_to_string(path).expect("read the shared redaction vectors");
    let vectors: Vec<Vector> =
        serde_json::from_str(&raw).expect("parse the shared redaction vectors");
    assert!(!vectors.is_empty(), "the shared vector file is empty");
    vectors
}

#[test]
fn every_shared_vector_matches() {
    let vectors = load_vectors();

    let mut failures = Vec::new();
    for vector in &vectors {
        let actual = redact_secrets_at_boundary(&vector.input, vector.may_be_truncated);
        if actual != vector.expected {
            failures.push(format!(
                "{}: input={:?} may_be_truncated={} expected={:?} actual={:?}",
                vector.name, vector.input, vector.may_be_truncated, vector.expected, actual
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} shared vectors mismatched:\n{}",
        failures.len(),
        vectors.len(),
        failures.join("\n")
    );
}

#[test]
fn prompt_matches_shared_vectors() {
    let vectors = load_vectors();
    let eligible: Vec<&Vector> = vectors
        .iter()
        .filter(|vector| {
            !vector.may_be_truncated
                && vector.input.len() <= PROMPT_SCAN_BYTES
                && vector.expected.chars().count() <= PROMPT_MAX_CHARS
                && vector
                    .expected
                    .chars()
                    .all(|character| !character.is_control() || matches!(character, '\n' | '\t'))
        })
        .collect();
    assert!(
        !eligible.is_empty(),
        "no shared vector matched the prompt filter"
    );

    let mut failures = Vec::new();
    for vector in &eligible {
        let (actual, _) = bound_prompt(&vector.input);
        if actual != vector.expected {
            failures.push(format!(
                "{}: input={:?} expected={:?} actual={:?}",
                vector.name, vector.input, vector.expected, actual
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} shared prompt vectors mismatched:\n{}",
        failures.len(),
        eligible.len(),
        failures.join("\n")
    );
}

#[test]
fn redacts_complete_multiline_pem_private_key_blocks() {
    let canary = "Q0FOQVJZX1BSSVZBVEVfS0VZX0JPRFlfTEVBSw==";
    let cases = [
        (
            "RSA",
            format!(
                "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA0Z3VS5JJcds3xfn/ygWyF8PbnGy0AHB7Mhg\n{canary}\n-----END RSA PRIVATE KEY-----\nafter"
            ),
            "before\n[redacted private key]\nafter",
        ),
        (
            "EC",
            format!("-----BEGIN EC PRIVATE KEY-----\n{canary}\n-----END EC PRIVATE KEY-----"),
            "[redacted private key]",
        ),
        (
            "PKCS#8",
            format!("-----BEGIN PRIVATE KEY-----\n{canary}\n-----END PRIVATE KEY-----"),
            "[redacted private key]",
        ),
        (
            "OpenSSH",
            format!(
                "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAAB\n{canary}\n-----END OPENSSH PRIVATE KEY-----"
            ),
            "[redacted private key]",
        ),
        (
            "PGP private key block",
            format!(
                "-----BEGIN PGP PRIVATE KEY BLOCK-----\nVersion: GnuPG v2\n\n{canary}\n=YJ4a\n-----END PGP PRIVATE KEY BLOCK-----"
            ),
            "[redacted private key]",
        ),
        (
            "Encrypted PEM with RFC 1421 headers",
            format!(
                "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,0123456789ABCDEF\n\n{canary}\n-----END RSA PRIVATE KEY-----"
            ),
            "[redacted private key]",
        ),
        (
            "CRLF line endings",
            format!(
                "before\r\n-----BEGIN RSA PRIVATE KEY-----\r\nProc-Type: 4,ENCRYPTED\r\nDEK-Info: AES-128-CBC,0123456789ABCDEF\r\n\r\n{canary}\r\n-----END RSA PRIVATE KEY-----\r\nafter"
            ),
            "before\r\n[redacted private key]\r\nafter",
        ),
        (
            "ANSI and invisible controls inside PEM block",
            "\u{1b}[31m-----BEGIN RSA PRIVATE KEY-----\u{1b}[0m\nQ0FO\u{200b}QVJZX1BSSVZBVEVfS0VZX0JPRFlfTEVBSw==\n-----END RSA PRIVATE KEY-----".to_string(),
            "[redacted private key]",
        ),
    ];

    for (name, input, expected) in cases {
        let actual = redact_secrets_at_boundary(&input, false);
        assert_eq!(actual, expected, "{name}");
        assert!(!actual.contains(canary), "{name}: canary leaked");
        assert!(!actual.contains("-----END"), "{name}: footer leaked");
    }
}

#[test]
fn scrubs_truncated_pem_blocks_without_over_redacting_prose() {
    let canary = "Q0FOQVJZX1BSSVZBVEVfS0VZX0JPRFlfTEVBSw==";

    let truncated = format!(
        "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA0Z3VS5JJcds3xfn/ygWyF8PbnGy0AHB7Mhg\n{canary}"
    );
    assert_eq!(
        redact_secrets_at_boundary(&truncated, false),
        "[redacted private key]"
    );

    let truncated_encrypted = format!(
        "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,0123456789ABCDEF\n\n{canary}\n-----END RSA PR"
    );
    assert_eq!(
        redact_secrets_at_boundary(&truncated_encrypted, false),
        "[redacted private key]"
    );

    let truncated_with_prose =
        format!("-----BEGIN RSA PRIVATE KEY-----\n{canary}\nError: permission denied");
    assert_eq!(
        redact_secrets_at_boundary(&truncated_with_prose, false),
        "[redacted private key]\nError: permission denied"
    );

    let header_with_prose = "-----BEGIN RSA PRIVATE KEY-----\nError: permission denied\nnext line";
    assert_eq!(
        redact_secrets_at_boundary(header_with_prose, false),
        "[redacted private key]\nError: permission denied\nnext line"
    );

    let header_with_single_word = "-----BEGIN RSA PRIVATE KEY-----\nafter";
    assert_eq!(
        redact_secrets_at_boundary(header_with_single_word, false),
        "[redacted private key]\nafter"
    );

    // Byte-cap truncation inside a PEM body under bound_tool_text and bound_prompt.
    let raw = format!(
        "{}-----BEGIN RSA PRIVATE KEY-----\n{canary}\n-----END RSA PRIVATE KEY-----",
        "x".repeat(TOOL_TEXT_SCAN_BYTES - 50)
    );
    let (bounded, was_cut) = bound_tool_text(&raw);
    assert!(was_cut);
    assert!(
        !bounded.contains("Q0FOQVJZ"),
        "unexpected leak: {bounded:?}"
    );

    let prompt = format!(
        "fix key:\n-----BEGIN RSA PRIVATE KEY-----\n{canary}\n-----END RSA PRIVATE KEY-----"
    );
    let (bounded_prompt, _) = bound_prompt(&prompt);
    assert_eq!(bounded_prompt, "fix key:\n[redacted private key]");
}

#[test]
fn strips_private_tags_across_multiline_nested_unclosed_and_mixed_inputs() {
    assert_eq!(PRIVATE_REDACTION_MARKER, "[PRIVATE]");
    assert_eq!(
        strip_private_tags("before <PRIVATE>secret\nline2</PrIvAtE> after"),
        "before [PRIVATE] after"
    );
    assert_eq!(
        strip_private_tags("a <private>outer <private>inner</private> tail</private> b"),
        "a [PRIVATE] b"
    );
    assert_eq!(
        strip_private_tags("<private>outer <private>inner</private> tail"),
        "<private>outer [PRIVATE] tail"
    );
    assert_eq!(
        strip_private_tags("before <private>unclosed trailing log"),
        "before <private>unclosed trailing log"
    );

    let (prompt, _) = bound_prompt(
        "fix bug <private>customer SSN 123-45-6789</private> key AKIAABCDEFGHIJKLMNOP",
    );
    assert_eq!(prompt, "fix bug [PRIVATE] key [redacted aws access key]");

    let (tool, _) = bound_tool_text("output <private>internal\nsecret</private> done");
    assert_eq!(tool, "output [PRIVATE] done");

    // Linear-time guard for pathological unclosed and deeply nested tags.
    let many_unclosed = "<private>log ".repeat(25_000);
    assert_eq!(
        redact_secrets_at_boundary(&many_unclosed, false),
        many_unclosed
    );

    let deep_nested = format!(
        "{}payload{}",
        "<private>".repeat(10_000),
        "</private>".repeat(10_000)
    );
    assert_eq!(redact_secrets_at_boundary(&deep_nested, false), "[PRIVATE]");
}
