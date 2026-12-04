# SonarLint for OpenIDEA

Runs SonarLint's language server (the one inside SonarQube for VS Code) and shows its issues in the editor and the
Problems view when a file is opened or saved. Java, JavaScript/TypeScript, Python, PHP, Go, HTML, CSS, XML, shell,
Terraform/YAML/JSON/Docker (IaC) and secrets. Standalone mode with SonarLint's default rules, telemetry off.

## Capabilities

- `process:sonarlint-ls` (high risk): starts the `sonarlint-ls` launcher, SonarLint's language server, and talks LSP
  to it over stdio. All analysis happens in that process; the plugin has no network access.
- `project.read`: reads the opened or saved file to send its text to the server, and publishes the issues.
- `events`: analyzes files when they are opened or saved.

## Install

From the marketplace (Settings › Plugins › Available › SonarLint), or from source as below. Either way, install the
server first.

```sh
./install-sonarlint-ls.sh                  # downloads the VSIX (bundled JRE) from open-vsx.org, writes ~/.local/bin/sonarlint-ls
cargo install --locked --git https://github.com/l0ng-ai/openidea --tag v0.1.57 ide-host --bin openidea-plugin
openidea-plugin build && openidea-plugin link   # then Settings › Plugins › Reload, grant process:sonarlint-ls
```

`~/.local/bin` must be on the PATH of your login shell. `SONARLINT_LS_VMARGS` passes extra JVM options.

## Test

```sh
cargo test                                        # protocol, URIs, conversion
SONARLINT_LS=sonarlint-ls cargo test -- --ignored # against the real server
```

## Limits

- The first analysis starts the JVM (~10 s); results that miss the 50 s call budget show on the next save.
- The server stops when OpenIDEA reclaims the idle plugin (5 min) and restarts on the next file.
- No connected mode, rule settings, quick fixes or Java classpath; Unix paths only.
