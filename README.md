# doge-shell (dogesh)

**dogesh** is an interactive shell written in Rust. Search command history by
project, filter command output as tables, and define new commands in Lisp.
AI suggestions and chat are optional.

[Usage](docs/usage.md) · [Commands](docs/commands.md) · [Configuration](docs/configuration.md) · [Lisp](docs/lisp-functions.md) · [AI](docs/ai-integration.md)

## Build and run

dogesh supports **Linux** (x86_64 and aarch64) and **macOS 13+** (Apple Silicon
and Intel). Windows is unsupported. Use Rust 1.95 or newer with Cargo and a
native build toolchain. On Linux, install [mold](https://github.com/rui314/mold)
for the [workspace linker configuration](.cargo/config.toml).

From the repository root, build the shell, run one command, then start an
interactive session.

```sh
cargo build --locked -p doge-shell --bin dogesh
./target/debug/dogesh -c 'echo hello'
./target/debug/dogesh
```

Type `exit` to return to the parent shell. For an optimized build, add
`--release` to the build command and use `./target/release/dogesh`.

## At the prompt

| To do this | Try |
| --- | --- |
| Find a command you ran before | Type part of it and press [Ctrl+R](docs/usage.md#history-search). Filter by project, status, or duration. |
| Complete a command, option, or path | Press [Tab](docs/usage.md#completion-selection), then use the arrow keys and Enter. |
| Find an action by name | Open the [command palette](docs/usage.md#command-palette) with Alt+X. |
| Correct a failed command | Press [Alt+F](docs/usage.md#command-suggestions) to edit the line before running it. |
| Repeat a sequence of commands | Press [Alt+M](docs/usage.md#macro-recorder) and select commands from history. |
| Explore built-ins and shortcuts | Run `help`, `help project`, or `help keys`. |

### Structured pipelines

Try this **inside dogesh** to list the five largest entries in the current
directory and show just their names and sizes.

```sh
ls -l |: sort -size | select name size | head 5
```

The `|:` operator uses the [schema for `ls -l`](output-schemas/ls.json) to
interpret sizes as numbers. See [Structured pipelines](docs/structured-pipelines.md)
for filtering, aggregation, CSV, JSON, and custom schemas.

## Configure dogesh

Add aliases, key bindings, and Lisp functions to `~/.config/dogesh/config.lisp`.
For example, give `ls -l` a shorter name.

```lisp
(alias "ll" "ls -l")
```

Run `reload` after editing the file. If a form fails, dogesh rolls back the
configuration. Use `doctor config` to inspect the last load.

## Guides

| Topic | Where to start |
| --- | --- |
| Everyday shell use | [Key bindings](docs/usage.md#key-bindings), [directory stack](docs/usage.md#directory-stack), [abbreviations](docs/usage.md#managing-abbreviations) |
| Command results | [Output history](docs/usage.md#command-output-history), [command blocks](docs/usage.md#command-blocks), [machine-readable output](docs/usage.md#machine-readable-output) |
| Projects and automation | [Project setup](docs/usage.md#project-onboarding), [task catalog](docs/usage.md#task-catalog), [cron jobs](docs/usage.md#cron-jobs) |
| Customization | [Configuration](docs/configuration.md), [Lisp functions](docs/lisp-functions.md), [GitHub notifications](docs/configuration.md#github-notifications) |
| Approvals and privacy | [Command confirmation](docs/configuration.md#command-confirmation), [secret management](docs/configuration.md#secret-management), [MCP servers](docs/configuration.md#mcp-configuration-details) |
| Optional AI | [Provider setup](docs/ai-integration.md), [background tasks and approvals](docs/ai-tasks.md) |

After configuring a provider, type `! explain this project` to chat. Use
`!&` followed by a request to keep working while a task runs. Enter `!&`
alone in the same session to review progress and pending approvals.

## Contributing

Start with the [crate map and validation guide](CONTRIBUTING.md). The shell
lives in [dsh](dsh/), built-ins in [dsh-builtin](dsh-builtin/), and embedded
completion definitions in [completions](completions/).

dogesh takes inspiration from Fish and Zsh and uses [skim](https://github.com/lotabout/skim)
for fuzzy selection.

## License

This project is licensed under the MIT license. See [LICENSE](LICENSE).
