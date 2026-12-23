# SSH host certificates and `known_hosts`

NexTerm uses the same OpenSSH `known_hosts` policy for direct targets, reconnects, targets reached through a bastion, the bastion itself, and **Test Connection**. By default it reads and saves keys in `~/.ssh/known_hosts`.

If the operating system denies read access to that file, NexTerm shows its full path. Choose **Use NexTerm's own list** from the desktop window to create a separate `known_hosts` file in the app data folder; no administrator rights are required. NexTerm never copies or changes the blocked file. You will be asked to verify known servers again, and saved identities and revocations from the blocked file will not apply. Other read errors do not offer this action. Linked phones and agents can only use existing verified SSH sessions and cannot enable the separate list.

The app file starts empty and persists across restarts. While access is denied, NexTerm reads and saves keys only there. Unknown hosts still require fingerprint verification, changed keys still warn, and revoked keys are refused. **Test Connection** and bastion authentication still require a known, trusted host key: connect to the server directly to verify and save its key first. If the app file cannot be read or saved, NexTerm stops rather than proceeding. If the OpenSSH file becomes readable again or goes missing, NexTerm automatically goes back to using the normal OpenSSH path.

To trust a host certificate, use a public CA key from a trusted administrator in an `@cert-authority` entry. The fields are the marker, the host pattern, and the CA's OpenSSH public key, in that order. For example:

```text
@cert-authority *.example.com,!excluded.example.com ssh-ed25519 <CA-public-key-base64>
@cert-authority [bastion.example.com]:2222 ssh-ed25519 <bastion-CA-public-key-base64>
```

Host patterns support comma-separated entries, `*`, `?`, `!` exclusions, `[host]:port` for non-default ports, and OpenSSH hashed hostnames. Hash lookup checks the lowercase ASCII hostname and also the literal spelling for compatibility with older entries. The certificate must name the hostname (without the port) as a principal. Multiple matching CA entries are allowed.

Only a matching `@cert-authority` entry makes NexTerm prefer certificate algorithms. A presented certificate is rejected if no matching CA signed it, if it is not a host certificate, if the host is not among its principals, if the current time is outside its validity period, or if it contains unsupported critical options. A matching plain pin cannot override a rejected certificate. Without a matching CA, the plain public-key rules apply.

A matching `@revoked` entry takes precedence over both a plain pin and an authority, including when it revokes the certificate's signing key. At rekey, NexTerm reads the current policy again and refuses a revoked identity or CA from the initial exchange. An expired certificate or a replaced CA does not end an open session; a revocation, an invalid matching `@revoked` line or an unreadable file does. Russh 0.66.2 exposes the peer identity only during that initial exchange, not any different key or certificate sent during rekey. Verification errors are not trust prompts. Saving or replacing a plain key does not edit CA or revocation lines.

## Local regression check

On Unix with OpenSSH `sshd`, `ssh-agent` and `ssh-add` installed:

```sh
cd src-tauri
cargo test --lib ssh::openssh_interop_tests::openssh_loopback_interop -- --ignored --nocapture
```

The opt-in test starts two servers on high loopback ports and an isolated agent. It uses a temporary home with generated keys and does not test account passwords or PAM. The test stops its child processes and removes its fixture files on exit.
