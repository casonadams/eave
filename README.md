# Eave

Manage dotfiles in place with Git. Eave uses yadm's repository layout, paths,
and configuration keys, so you can use your existing yadm repository directly.

By default, Eave installs encryption patterns as Git exclusions before
forwarding Git commands. They do not untrack files already in Git, and Git can
override them with `git add -f` or a higher-priority `.gitignore` rule.
Git storage inside the working tree is also excluded so a bulk add does not
normally stage the repository's own files.

## Install

Build from a checkout with `cargo install --locked --path .`. After the first
release, use `cargo install --locked eave` or download the archive for your
platform from [GitHub Releases](https://github.com/casonadams/eave/releases).
Archives include the binary, Zsh plugin, and man page. Cargo only installs the
binary; it can print both assets:

```zsh
source <(eave completion zsh)  # after compinit or zload setup
eave man | man -l -
```

If you use zload, you can load `casonadams/eave` as a plugin instead of sourcing
the generated script. Install the binary separately.

## Use

```sh
eave init
eave add ~/.zshrc
eave commit -m 'Track Zsh configuration'
```

Set a remote with `eave remote add origin <url>` and push as you would with Git.
On a new machine, use `eave clone <url> --no-bootstrap` to check out missing
files without replacing existing files or running bootstrap.

## Release setup

Release Please opens release PRs from Conventional Commits on `main`. Merging a
release PR triggers crates.io publication and builds the release archives and
`SHA256SUMS`. Configure these settings before the first release:

1. In **Settings > Actions > General**, allow GitHub Actions to create pull
   requests before running Release Please. If the first run failed because this
   setting was off, rerun **Release** after enabling it.
2. In **Settings > Pages**, select **GitHub Actions** as the source. Run
   **Deploy GitHub Pages** on `main` if the first attempt failed.
3. Before merging the first release PR, create the `crates-io` Actions
   environment and add an expiring `CARGO_REGISTRY_TOKEN` secret allowed to
   publish a new crate.
4. After the first publish, register `release.yml` and the `crates-io` environment
   under **Trusted Publishing** for `eave` on crates.io. Remove the GitHub secret
   so the next release uses OIDC, then revoke the token after that release
   succeeds.

The Pages workflow deploys `www/` separately on changes to the site or workflow.
