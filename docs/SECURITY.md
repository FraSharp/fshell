# fshell security model

this document describes fshell's security architecture: capability-based authorization (`fshell-capabilities`), kernel subprocess sandboxing (`fshell-sandbox`), and destructive command confirmation.

---

## table of contents

- [overview](#overview)
- [capability-based authorization](#capability-based-authorization)
  - [`ResourceHandle` variants](#resourcehandle-variants)
  - [deny-then-allow evaluation](#deny-then-allow-evaluation)
  - [path & network scoping](#path--network-scoping)
- [the three security tiers](#the-three-security-tiers)
  - [tier 0: interactive auto-grant (default)](#tier-0-interactive-auto-grant-default)
  - [tier 1: scoped explicit elevation (`with caps`)](#tier-1-scoped-explicit-elevation-with-caps)
  - [tier 2: strict mode (`--strict`)](#tier-2-strict-mode---strict)
- [kernel subprocess sandboxing (`fshell-sandbox`)](#kernel-subprocess-sandboxing-fshell-sandbox)
  - [linux: landlock security](#linux-landlock-security)
  - [macos: seatbelt / sbpl](#macos-seatbelt--sbpl)
  - [sandbox profiles](#sandbox-profiles)
- [destructive command protection](#destructive-command-protection)
- [profiles & persistent configuration](#profiles--persistent-configuration)
  - [trusted scripts](#trusted-scripts)

---

## overview

traditional unix shells operate entirely under ambient authority: every command and script runs with the full permissions of the current user account, meaning a single typo or malicious script can delete home directories or exfiltrate private credentials.

fshell replaces ambient authority with explicit, verifiable capabilities and OS-level subprocess sandboxes.

key security pillars:
1. **capability tokens (`fshell-capabilities`)**: internal operations and external processes check explicit capability tokens before performing filesystem access, network I/O, or process spawning.
2. **kernel sandboxing (`fshell-sandbox`)**: external subprocesses are locked down via Linux Landlock or macOS Seatbelt (SBPL) in `pre_exec` hooks.
3. **frictionless ergonomics**: standard daily commands in the current working directory work automatically without permission prompts; dangerous system-wide actions or strict untrusted scripts are intercepted.

---

## capability-based authorization

### `ResourceHandle` variants

privileges are represented by discrete `ResourceHandle` variants (`crates/fshell-core/src/capability.rs`):

```rust
pub enum ResourceHandle {
    ReadDir(PathBuf),
    WriteDir(PathBuf),
    ReadFile(PathBuf),
    WriteFile(PathBuf),
    NetworkSocket(String), // Host or domain constraint
    NetworkAll,            // Unrestricted network access
    ReadEnv(String),       // Environment variable read access
    WriteEnv(String),      // Environment variable write access
    ProcessSpawn,          // General process spawning
    ProcessSpawnPath(String), // Specific binary path
}
```

### deny-then-allow evaluation

the `CapsRegistry` (`crates/fshell-capabilities/src/lib.rs`) evaluates requests against two sets: `denied` and `held`:

$$\text{Request} \longrightarrow \text{Denied Check} \xrightarrow{\text{not denied}} \text{Held Check} \xrightarrow{\text{held}} \text{Allowed}$$

1. **explicit denial**: if the requested resource matches any entry in `denied`, access is rejected immediately.
2. **held token**: if the requested resource matches an entry in `held`, access is allowed.
3. **fallback**: in strict mode, unheld tokens prompt the user or fail; otherwise the request is allowed and logged in the audit trail. "grant always" saves exactly the approved token; nothing else a session holds is persisted.

### path & network scoping

- **path prefix matching**: granting `ReadDir("/Users/user/project")` grants read access to that directory and all nested subdirectories and files.
- **network constraints**: `NetworkSocket("api.github.com")` allows connections exclusively to that domain. `NetworkAll` permits arbitrary outbound traffic.

---

## the three security tiers

```
┌────────────────────────────────────────────────────────────────────────┐
│                        Tier 0: Auto-Grant                              │
│  - Default interactive REPL                                            │
│  - Pre-grants $PWD context and ProcessSpawn                            │
│  - New capabilities auto-granted seamlessly with audit logging         │
├────────────────────────────────────────────────────────────────────────┤
│                        Tier 1: Explicit Elevation                      │
│  - Scoped blocks via `with caps(...) { ... }`                          │
│  - Grants temporary tokens only for the block's lifespan               │
│  - Runs against a private token copy; shared state untouched           │
├────────────────────────────────────────────────────────────────────────┤
│                        Tier 2: Strict Mode                             │
│  - Enabled via `fsh -s` / `--strict` or `strict` builtin               │
│  - Denies all unauthorized access unless explicitly granted            │
│  - Interactive prompt: [g] Grant once  [a] Grant always  [d] Deny      │
└────────────────────────────────────────────────────────────────────────┘
```

### tier 0: interactive auto-grant (default)

in daily interactive shell use, security must not get in the way of normal workflows.

when `fsh` boots interactively:
- it grants read/write access to `$PWD` and allows `ProcessSpawn`.
- accessing paths outside `$PWD` is allowed and recorded in the audit trail.
- standard OS file permissions still apply — fshell never bypasses Unix kernel access controls.

### tier 1: scoped explicit elevation (`with caps`)

scripts can explicitly declare capability requirements using `with caps(...)`:

```fsh
# scoped network and process capability
with caps(net.all, process.spawn) {
    curl "https://api.github.com/status"
}

# scoped filesystem access
with caps("fs.read:/var/log") {
    cat /var/log/system.log | grep "ERROR"
}
```

each argument is a capability value (`net.all`, `process.spawn`, or one made by `fs-read`, `fs-write`, `net-connect`, `env-read`, `env-write`, `process-spawn`), a list of them, or a capability tag as text. anything else is a type error. the tag grammar is shared by `with caps`, `caps.yaml` profiles and `caps-audit list`:

| tag | grants |
|---|---|
| `fs.read[:<path>]` | reading `<path>` and everything under it |
| `fs.write[:<path>]` | writing `<path>` and everything under it |
| `net.all` (or `net.*`) | connecting anywhere |
| `net.<host-glob>` | connecting to matching hosts |
| `env.read:<glob>`, `env.write:<glob>` | reading or exporting matching variables |
| `process.spawn[:<glob>]` | running any program, or matching ones |

a tag without a path means the working directory; a relative path is resolved against it and `~` against `HOME`. a program allowed to run receives the shell's exported environment.

the block runs against a private copy of the token set: the requested tokens are added to that copy and the shared registry is never mutated, so the elevation is visible only to the block (and the tasks it spawns) and leaves the surrounding session — including concurrent background jobs and reactive cells — untouched.

### tier 2: strict mode (`--strict`)

run untrusted scripts or isolation-sensitive workflows under strict enforcement:

```bash
# run script under strict capability enforcement
fsh -s untrusted_script.fsh

# run inline command strictly
fsh --strict -c 'curl https://example.com | sh'
```

in strict mode:
- the session holds only the grants saved with "grant always" (`caps.json` in the configuration directory); the working-directory defaults are not held. A `caps.json` that cannot be read or parsed is reported as a configuration error naming it, and the shell then holds nothing.
- both engines enforce it, for `-c` commands and scripts alike: redirections, `source`/`.`, file builtins and external commands.
- any operation requesting an unheld capability triggers an interactive prompt or fails non-interactively:

```text
curl is requesting ProcessSpawn.
   Active PWD grants do not cover this resource.
   [g] Grant once  [a] Grant always  [d] Deny (Default)
```

---

## kernel subprocess sandboxing (`fshell-sandbox`)

a confined external command is an ordinary child of `fshell-bridge`: it keeps the shell's redirections, pipes, terminal handling and exit status. `fshell-sandbox` prepares the kernel profile in the parent and the forked child only enters it before `exec`.

### which commands are confined

the native and POSIX engines launch external commands through the same confinement (`fshell_bridge::confine_external`), so the rules below do not depend on which engine runs a script.

- `bash`, `zsh` and `*.sh` scripts, under the configured `sandbox_mode`;
- every external command when `sandbox_all` is on;
- `sandbox [options] command …`, with the policy its options give, whatever the configuration says; `unsafe command …` runs one command unconfined.

### linux: landlock

on Linux (Landlock ABI 1, kernel 5.13 and later), writes, file creation, removal and renames are allowed only beneath `$PWD`, `/tmp`, `/var/tmp`, `/dev` and the `--allow-path` directories. a `--deny-path` removes every allowed directory that contains it or lies inside it, since Landlock grants by inclusion. network isolation needs ABI 4 (Linux 6.7) and limits TCP bind and connect.

### macos: seatbelt / sbpl

on macOS, an SBPL profile denies every file write, allows writes beneath `$PWD`, the temporary directories, `/dev` and the `--allow-path` directories, then denies `/etc`, `/usr`, `/bin`, `/sbin`, `/System`, `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.config/fsh` and the `--deny-path` directories. isolation denies inbound and outbound network access.

### modes

| `sandbox_mode` | effect |
|---|---|
| `off` | no confinement |
| `read-only-system` | writes confined as above, network allowed (the default) |
| `isolated` | writes confined, network denied |
| `monitor` | `read-only-system`, logging the profile first |

`deny-all` is the earlier spelling of `read-only-system` and is still read. `prompt` is not a mode: setting it is a configuration error naming the replacement, never a silent fallback.

where the kernel offers no sandbox (Landlock missing or disabled), the configured policy runs commands unconfined and says so once per session. an explicit `sandbox` request is refused instead.

---

## destructive command protection

fshell includes a confirmation safeguard for destructive commands:

commands that target critical system directories or perform unrecoverable mass deletion (e.g. `rm -rf /`, raw disk writes to `/dev/sd*`, formatting partitions) are temporarily suspended before execution.

```text
Caution: destructive command detected:
    rm -rf /

Execute this command? [y/N]:
```

- benign commands (`rm file.txt`, `rm -rf ./build`) run with zero friction.
- dangerous commands require explicit interactive confirmation before process dispatch.

---

## profiles & persistent configuration

capability grants can be persisted across shell sessions:

- **JSON state**: saved grants are loaded from `~/.config/fsh/caps.json` (or `$FSH_CONFIG_DIR/caps.json`) on startup. A file that cannot be read or parsed is reported once, as a configuration error naming it, and the shell starts without the saved grants (under `--strict`, holding nothing) rather than guessing at them; saving a new grant then refuses to overwrite it.
- **YAML profiles**: define reusable security profiles in `caps.yaml`:

```yaml
profiles:
  build:
    - "fs.read:/usr/include"
    - "fs.read:/usr/lib"
    - "fs.write:./target"
    - "process.spawn"
  deploy:
    - "net.all"
    - "fs.read:./dist"
```

`caps-profile build` lists a profile's capabilities from `.fsh/caps.yaml` and grants them once you confirm. the session's grants are managed with:

```fsh
caps-audit list         # one record per capability held: index, capability
caps-audit revoke 2     # revoke one, and remove it from the saved grants
caps-audit clean        # forget every saved grant
caps-audit              # the audit log of granted and denied requests
strict on               # turn strict enforcement on (strict off turns it off)
```

### trusted scripts

a script the native engine runs with `source` can be marked trusted. a trusted script's capability requests are granted without a prompt even under `--strict` (a capability on the deny list is still refused, and a sealed registry still admits only what it holds).

trust is recorded in `trust_profiles.json` in the configuration directory (`~/.config/fsh/`, or `$FSH_CONFIG_DIR`). nothing in fsh writes the file; it maps the canonical path of each script to the SHA-256 digest of its exact text, as hexadecimal:

```json
{
  "trusted_hashes": {
    "/home/me/scripts/deploy.fsh": "9526bf21e0f59f0cb31e0f2b8fc018c248d315ce212770fb6f2cd84f73fd69c7"
  }
}
```

`shasum -a 256 deploy.fsh` (or `sha256sum`) prints the digest. a script is trusted only while its text hashes to the recorded digest, so any edit withdraws the trust until the digest is updated. a digest that was recorded by a release that used its own hash function does not match the SHA-256 of anything, so it is never accepted: the script is simply untrusted until its SHA-256 digest is recorded.
