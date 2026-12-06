# Crypto inventory (CRYPTO-INV-1): Infantry AI

The full inventory and post-quantum migration plan for BattalionOS, Services, the apps and Infantry AI is one document
in the BattalionOS repo: [docs/security/crypto-inventory.md](https://github.com/SuperiorSoft-LLC/BattalionOS/blob/crypto-inv-1/docs/security/crypto-inventory.md)
(items S14-S17, T7-T9, E5-E7, R10-R13). It was surveyed on the `battalion-os` line (0.8.20, the Rust daemon in `rust/`
and the Tauri app in `app/src-tauri`); this page lists only what is specific to Infantry AI.

- **Remote-runner link:** rustls 0.23.46 on the `ring` provider, TLS 1.2 and 1.3, a self-signed ECDSA P-256 runner
  certificate pinned by SHA-256, bearer `irb1.<name>.<pin>.<secret>`. Agent commands and repository content cross it,
  so it is the main harvest-now-decrypt-later risk here. Plan: aws-lc-rs provider (X25519MLKEM768 by default), TLS 1.3
  only, an algorithm prefix on the pin (follow-ups PQ-TLS-1, CRYPTO-TAG-1).
- **Plugin signatures:** `module.sig.json` is Ed25519 (ring) over a SHA-256 folder digest with no algorithm field;
  `plugin-signers.json` assumes a raw Ed25519 key. Plan: an `alg` field, then dual Ed25519 + ML-DSA (PQ-SIG-3, owner keys).
- **Updates:** the desktop shell uses tauri-plugin-updater (minisign Ed25519); the Android APK feed carries no signature
  (HTTPS + SHA-256 + Android APK signing). Plan: sign the Android feed (ANDROID-FEED-SIG-1, owner) and dual signatures.
- **Vault:** AES-256-GCM with a DPAPI / keychain / secret-tool master key (fine against quantum attacks). Records
  `{nonce, ct}` have no algorithm field. `INFANTRY_KEYSTORE_KEY` is turned into a key by one unsalted SHA-256: the
  weakest KDF in the survey (INFANTRY-KDF-1). Backups (PBKDF2 600k + AES-256-GCM, fully tagged) are the model format.
- **Tokens:** daemon, phone, CLI and tunnel tokens are >= 128-bit and compared through SHA-256 in constant time; they
  have no prefix or version. Runner and phone secrets are stored in plaintext files (CRYPTO-HYGIENE-1).
- **HTTP clients:** the daemon and CLI use native-tls (the OS TLS stack); the Tauri app's reqwest uses rustls on
  aws-lc-rs, which already offers X25519MLKEM768.
- **SSH:** the Sites SSH half is still Kotlin (Apache MINA SSHD 2.14.0, no ML-KEM); the Rust port should use russh,
  which already prefers `mlkem768x25519-sha256`.
