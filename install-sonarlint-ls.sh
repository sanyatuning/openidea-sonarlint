#!/bin/sh
# Installs SonarLint's language server (from the SonarQube for VS Code package, with its bundled JRE)
# and a `sonarlint-ls` launcher on PATH for the OpenIDEA SonarLint plugin.
set -eu
dest="${XDG_DATA_HOME:-$HOME/.local/share}/sonarlint-ls"
bin="${BIN_DIR:-$HOME/.local/bin}"
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) platform=linux-x64 ;;
  Darwin-arm64) platform=darwin-arm64 ;;
  Darwin-x86_64) platform=darwin-x64 ;;
  *) echo "unsupported platform: $(uname -s)-$(uname -m)" >&2; exit 1 ;;
esac
url="$(curl -fsSL "https://open-vsx.org/api/SonarSource/sonarlint-vscode/$platform/latest" | sed -n 's/.*"download":"\([^"]*\)".*/\1/p')"
[ -n "$url" ] || { echo "no SonarLint package for $platform on open-vsx.org" >&2; exit 1; }
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
echo "downloading $url"
curl -fL# -o "$tmp/sonarlint.vsix" "$url"
rm -rf "$dest"
mkdir -p "$dest" "$bin"
unzip -q "$tmp/sonarlint.vsix" 'extension/*' -d "$tmp"
mv "$tmp/extension"/* "$dest"
cat >"$bin/sonarlint-ls" <<LAUNCHER
#!/bin/sh
d="$dest"
java="\$(ls "\$d"/jre/*/bin/java 2>/dev/null | head -1)"
set --
for a in go java js php python html xml text iac lintomnisharp; do set -- "\$@" "\$d/analyzers/sonar\$a.jar"; done
exec "\${java:-java}" -Dsonarlint.telemetry.disabled=true -XX:-UseBASE64Intrinsics \${SONARLINT_LS_VMARGS:-} \\
  -jar "\$d/server/sonarlint-ls.jar" -stdio -analyzers "\$@"
LAUNCHER
chmod +x "$bin/sonarlint-ls"
echo "installed: $bin/sonarlint-ls"
