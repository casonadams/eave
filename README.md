# Eave

*In the beginning, there was yadm. Then came Eave.*

An eave is the edge of a roof. This one keeps the dotfiles in `$HOME` under Git.

## Install

Homebrew:

```sh
brew install casonadams/tap/eave
```

Fedora (DNF; x86-64 and ARM64):

```sh
curl -fsSLO https://casonadams.github.io/eave/rpm/eave.repo
sudo install -m 0644 eave.repo /etc/yum.repos.d/eave.repo
sudo dnf install eave
```

DNF checks both repository metadata and package signatures. The signing key
fingerprint is `34A6 EE26 A6E9 5FB4 9B9F 445A E611 A09F 0F7B 5CB4`.

Install from crates.io with `cargo install --locked eave`, or check
[GitHub Releases](https://github.com/casonadams/eave/releases) for a prebuilt
archive for your platform. Build from a checkout with `cargo install --locked --path .`.

Or install with [mise](https://mise.jdx.dev/) and a Rust toolchain:

```sh
mise use -g cargo:eave@latest
```

Archives include the binary, Zsh plugin, and man page. If you installed only
the binary, it can print the completion and man page:

```zsh
source <(eave completion zsh)  # after compinit or zload setup
eave man | man -l -
```

If you use [zload](https://github.com/casonadams/zload), a Zsh plugin manager,
run `zload casonadams/eave` instead of sourcing the generated completion script.
Install the Eave binary separately.

## Use

```sh
eave init
eave add ~/.zshrc
eave commit -m 'Track Zsh configuration'
```

Set a remote with `eave remote add origin <url>` and push as you would with Git.
On a new machine, use `eave clone <url> --no-bootstrap` to check out missing
files without replacing existing files or running bootstrap.

By default, Eave installs encryption patterns as Git exclusions before
forwarding Git commands. They do not untrack files already in Git, and Git can
override them with `git add -f` or a higher-priority `.gitignore` rule.
Git storage inside the working tree is also excluded so a bulk add does not
normally stage the repository's own files.

## Switch from yadm

If you already use yadm 3 on this machine, install Eave and run:

```sh
yadm introspect repo
eave introspect repo
eave status
eave list -a
```

The first two commands should print the same repository path, normally
`~/.local/share/yadm/repo.git`. If you use path overrides such as
`--yadm-repo` or `--yadm-data`, pass the same flags to Eave.

Once the paths match, use `eave` in place of `yadm`. Your history, staged
changes, remotes, and files stay where they are. Don't run `eave init` or
`eave clone` for an existing local setup. For a pre-yadm-3 layout, back up
your dotfiles repository and run `yadm upgrade` before switching.
