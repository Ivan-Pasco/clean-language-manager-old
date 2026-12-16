# Clean Language Manager

A cross-platform version manager for the Clean Language compiler, similar to rustup for Rust or nvm for Node.js.

## ⚡ Quick Start

### One-Line Installation

**Unix/Linux/macOS:**
```bash
curl -sSL https://github.com/Ivan-Pasco/clean-language-manager-old/releases/latest/download/install.sh | bash
```

**Windows PowerShell:**
```powershell
iwr https://github.com/Ivan-Pasco/clean-language-manager-old/releases/latest/download/install.ps1 | iex
```

### 🚀 **NEW: Fully Automated Setup**
```bash
# Automatic shell detection and PATH configuration
cleen init

# 🔧 Initializing Clean Language Manager
# 
# 📁 Clean Language Manager directories:
#   - Manager directory: "/Users/you/.cleen"
#   - Binary directory: "/Users/you/.cleen/bin"
#   - Versions directory: "/Users/you/.cleen/versions"
#
# 🛣️  Configuring PATH for Clean Language Manager
#
# Detected shell: zsh
# Configuration file: /Users/you/.zshrc
#
# Would you like to automatically add Clean Language Manager to your PATH? (Y/n): 
# ✅ Successfully configured PATH!
#
# 🔄 To apply the changes:
#   1. Restart your terminal, OR
#   2. Run: source /Users/you/.zshrc
#
# Then run 'cleen doctor' to verify your setup.
```

### Complete Setup
```bash
# Verify everything works
cleen doctor

# List available Clean Language versions from GitHub
cleen available

# Install the latest version. The first install is activated automatically
# and also installs Clean Runner, the runtime behind `cln run`.
cleen install latest

# Now `cln` command is available!
cln --version
cln run hello.cln
```

## Features

### 🚀 **Automated Experience**
- **One-Line Installation**: Fully automated installation with PATH configuration
- **Interactive Setup**: Smart shell detection with automatic config file updates (`cleen init`)
- **Zero Configuration**: Works out-of-the-box with sensible defaults
- **Professional UX**: Clear guidance, error recovery, and helpful feedback

### ⚙️ **Version Management**
- **Multi-version Support**: Install and manage multiple Clean Language compiler versions
- **Easy Switching**: Switch between versions with simple commands (`cleen use <version>`)
- **GitHub Integration**: Direct access to official Clean Language releases (`cleen available`)
- **Isolated Installations**: Each version stored separately with automatic routing

### 🔧 **Platform & Shell Support**
- **Cross-Platform**: Native support for macOS (Intel & Apple Silicon), Linux, and Windows
- **Shell Integration**: Supports bash, zsh, and fish with proper syntax and PATH management
- **Environment Diagnostics**: Built-in health checking and troubleshooting (`cleen doctor`)
- **Smart Error Handling**: Helpful error messages with recovery suggestions

## Installation

### Quick Install (Recommended)

#### Unix/Linux/macOS
```bash
curl -sSL https://github.com/Ivan-Pasco/clean-language-manager-old/releases/latest/download/install.sh | bash
```

#### Windows (PowerShell)
```powershell
iwr https://github.com/Ivan-Pasco/clean-language-manager-old/releases/latest/download/install.ps1 | iex
```

### Manual Installation

1. **Download** the appropriate binary for your platform from [Releases](https://github.com/Ivan-Pasco/clean-language-manager-old/releases/latest):
   - **Linux (x86_64)**: `cleen-linux-x86_64.tar.gz`
   - **macOS (Intel)**: `cleen-macos-x86_64.tar.gz`
   - **macOS (Apple Silicon)**: `cleen-macos-aarch64.tar.gz`
   - **Windows (x86_64)**: `cleen-windows-x86_64.zip`

2. **Extract** the archive:
   ```bash
   # Unix/Linux/macOS
   tar -xzf cleen-*.tar.gz
   
   # Windows
   # Extract using Windows Explorer or 7-Zip
   ```

3. **Move** the binary to a directory in your PATH:
   ```bash
   # Unix/Linux/macOS
   sudo mv cleen /usr/local/bin/
   
   # Or to user directory
   mkdir -p ~/.local/bin
   mv cleen ~/.local/bin/
   ```

4. **Initialize** the environment:
   ```bash
   cleen init
   ```

### From Source

```bash
git clone https://github.com/Ivan-Pasco/clean-language-manager-old.git
cd clean-language-manager
cargo build --release
cp target/release/cleen ~/.local/bin/  # or your preferred location
```

## Usage

### Initial Setup
```bash
# Set up your environment (adds cleen to PATH)
cleen init

# Verify everything is working
cleen doctor
```

### Version Management
```bash
# Install a specific version
cleen install 1.2.3

# List installed versions
cleen list

# Switch to a version (makes it active); `latest` means the newest installed
cleen use 1.2.3
cleen use latest

# List available versions from GitHub
cleen available

# Uninstall a version
cleen uninstall 1.2.3
```

### Clean Runner (runtime for `cln run`)
```bash
# Installed automatically with the first compiler install. Manual control:
cleen runner install          # pinned version
cleen runner install latest   # newest release
cleen runner list
cleen runner status
cleen runner uninstall 0.2.14
```

### News and Security Alerts (optional)
```bash
# Open the sign-up page for security alerts and news about the new toolchain
cleen register

# Print the sign-up link instead of opening the browser
cleen register --print

# Sign up from the terminal, no browser needed (phone and extra topics optional)
cleen register --email you@example.com --name "Your Name" [--phone "+1 555 0100"] [--releases] [--news]
```

Sign-up happens on account.cleanlanguage.dev, and nothing is subscribed until you click the confirmation email. `cleen` keeps no personal data; with `--email` it sends only what you typed to the account service. After the first successful install, `cleen` asks once for an email for security alerts (press Enter to skip), only in an interactive terminal and never in CI. Set `CLEEN_REGISTER_HINT=off` to turn it off.

### Publishing to Clean Cloud
```bash
# Build the app in this folder and put it on a free test address
cleen deploy

# Send the tested version live (14 days free, then $15 a month)
cleen live
cleen live --stop          # take the live app offline; the test version stays

cleen status               # addresses, answering, visits, bill
cleen logs [--live] [--last N]

cleen login                # sign in without deploying
cleen logout
```

The app's name on Clean Cloud is the folder's name; `--app <name>` picks another. Signing in always happens in the browser: `cleen` shows a code, opens the connect page and waits for you to confirm, then keeps the sign-in in `~/.cleen/cloud.json` (readable only by you). In CI, set `CLEAN_CLOUD_TOKEN` instead. Every command takes `--json` for AI helpers. The commands, their words and their JSON answers are described in [system-documents/CLOUD_COMMANDS.md](system-documents/CLOUD_COMMANDS.md).

### Keeping `cleen` Itself Up to Date
```bash
# Replace the running cleen binary with the newest release (keeps a backup)
cleen self-update
```

Once a day, any `cleen` command looks up the newest `cleen` release and remembers it. While a newer version is known, every command ends with a one-line notice; nothing is replaced until you run `cleen self-update`. A pending **major** upgrade (for example 0.x to 1.x) also pauses `cleen install`, because a new major usually changes the release layout the manager must understand. `cleen self-update` always works, so you are never locked out. Set `CLEEN_UPDATE_CHECK=off` to disable the lookup and the notice, or `CLEEN_ALLOW_OUTDATED=1` to run `cleen install` despite a pending major upgrade.

### Getting Help
```bash
# Show help for all commands
cleen --help

# Show help for a specific command
cleen install --help
```

## Architecture

The manager organizes versions in isolated directories:

```
~/.cleen/
├── bin/cln                    # Shim to active version
├── versions/
│   ├── 1.2.3/cln             # Version-specific binaries
│   └── 1.3.0/cln
├── clean-runner/
│   └── 0.2.14/clean-runner   # Runtime used by `cln run` (newest wins)
└── config.json               # Manager configuration
```

## How It Works

Clean Language Manager stores different compiler versions in isolated directories and uses a shim system to route the `cln` command to the currently active version:

1. **Download**: Fetches compiler binaries from GitHub releases
2. **Install**: Extracts and stores each version in `~/.cleen/versions/<version>/`
3. **Activate**: Creates a symlink/shim in `~/.cleen/bin/cln` pointing to the active version
4. **Route**: When you run `cln`, it automatically uses the active version

## Troubleshooting

### Command Not Found
If you get `command not found: cleen`:
1. Make sure the binary is in your PATH: `echo $PATH`
2. Run `cleen init` to get setup instructions
3. Restart your terminal after updating your shell configuration

### Clean Language Not Working
If `cln` doesn't work after installation:
1. Run `cleen doctor` to diagnose issues
2. Make sure you've activated a version: `cleen use <version>`
3. Check that `~/.cleen/bin` is in your PATH

### Permission Issues
If you get permission errors:
- On Unix systems, make sure the binary is executable: `chmod +x cleen`
- On Windows, you may need to run PowerShell as Administrator

## Development

See [TASKS.md](TASKS.md) for current implementation progress and [CLAUDE.md](CLAUDE.md) for development guidance.

### Building from Source

```bash
# Check compilation
cargo check

# Run with help
cargo run -- --help

# Test a command
cargo run -- doctor

# Build release binary
cargo build --release
```

### Contributing

1. Fork the repository
2. Create a feature branch
3. Make your changes
4. Run tests: `cargo test`
5. Submit a pull request

## Related Projects

- [Clean Language Compiler](https://github.com/Ivan-Pasco/clean-language-compiler-old) - The main compiler this tool manages

## License

MIT License