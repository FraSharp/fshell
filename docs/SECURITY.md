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
- [in-process archive extraction](#in-process-archive-extraction)
- [kernel subprocess sandboxing (`fshell-sandbox`)](#kernel-subprocess-sandboxing-fshell-sandbox)
  - [linux: landlock security](#linux-landlock-security)
  - [macos: seatbelt / sbpl](#macos-seatbelt--sbpl)
  - [sandbox profiles](#sandbox-profiles)
- [destructive command protection](#destructive-command-protection)
- [profiles & persistent configuration](#profiles--persistent-configuration)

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

privileges are represented by discrete `ResourceHandle` variants (`crates/fshell-core/src/val.rs`):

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
- the session holds only the grants saved with "grant always" (`caps.json` in the configuration directory); the working-directory defaults are not held.
- both engines enforce it, for `-c` commands and scripts alike: redirections, `source`/`.`, file builtins and external commands.
- any operation requesting an unheld capability triggers an interactive prompt or fails non-interactively:

```text
curl is requesting ProcessSpawn.
   Active PWD grants do not cover this resource.
   [g] Grant once  [a] Grant always  [d] Deny (Default)
```

---

## in-process archive extraction

`extract` is a native builtin, not a subprocess: it requires `ReadFile` for the archive and `WriteDir` for the existing destination, but not `ProcessSpawn`. The libarchive reader receives only an already-open file descriptor and is configured with in-process decoders; libarchive's disk writer and external-program filters are not used. Entries are decoded into a private staging tree under a destination directory handle. Before publication, the extractor rejects absolute and parent-traversing paths, links that leave the extracted tree, special files, duplicate entries, existing-file conflicts, and archives exceeding the decoded-byte or entry limits. No single transaction can atomically publish multiple top-level paths, so an I/O failure *during publication* can leave earlier paths in place.

This is not a kernel sandbox for libarchive itself. The native decoder remains part of fshell's memory-safety attack surface: keep the system libarchive and codecs updated, rebuild fsh after security updates, and treat untrusted archives cautiously. Released binaries statically link these libraries; upgrading an installed library alone does **not** patch an existing release binary. The byte and entry budgets limit extraction output, not every possible allocation inside a codec.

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
| `read-only-system` | writes confined as above, network allowed |
| `isolated` | writes confined, network denied |
| `prompt` | asks on a terminal whether to run the command confined; without a terminal, `read-only-system` |
| `monitor` | `read-only-system`, logging the profile first |
| `off` | no confinement |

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

- **JSON state**: saved grants are loaded from `~/.config/fsh/caps.json` (or `$FSH_CONFIG_DIR/caps.json`) on startup.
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
