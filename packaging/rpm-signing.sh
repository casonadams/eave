#!/usr/bin/env bash

rpm_signing_init() {
  local work=$1 rpm_public_key public_fingerprints secret_fingerprints
  : "${EAVE_RPM_SIGNING_KEY:?EAVE_RPM_SIGNING_KEY is required}"
  work=$(cd -- "$work" && pwd)
  # shellcheck disable=SC2154
  rpm_public_key=$(cd -- "$script_dir/../www/rpm" && pwd)/RPM-GPG-KEY-eave
  [[ -f $rpm_public_key ]] || { echo "Missing pinned public key: $rpm_public_key" >&2; return 1; }

  mkdir -m 700 "$work/signing" "$work/verify"
  rpm_database="$work/rpmdb"
  mkdir -p "$rpm_database"
  export GNUPGHOME="$work/signing"
  # Do not expose the signing key or GPG's import diagnostics.
  if ! printf '%s\n' "$EAVE_RPM_SIGNING_KEY" | gpg --batch --quiet --import 2>/dev/null; then
    unset EAVE_RPM_SIGNING_KEY
    echo 'Could not import RPM signing key' >&2
    return 1
  fi
  unset EAVE_RPM_SIGNING_KEY

  gpg --homedir "$work/verify" --batch --quiet --import "$rpm_public_key" 2>/dev/null
  public_fingerprints=$(gpg --homedir "$work/verify" --batch --with-colons --list-keys 2>/dev/null | awk -F: '$1 == "pub" { primary=1; next } primary && $1 == "fpr" { print $10; primary=0 }')
  secret_fingerprints=$(gpg --batch --with-colons --list-secret-keys 2>/dev/null | awk -F: '$1 == "sec" { primary=1; next } primary && $1 == "fpr" { print $10; primary=0 }')
  [[ $public_fingerprints =~ ^[0-9A-F]{40}$ && $secret_fingerprints == "$public_fingerprints" ]] || {
    echo 'Signing key does not match the single pinned public key' >&2; return 1;
  }
  # shellcheck disable=SC2034
  rpm_fingerprint=$public_fingerprints
  rpm --dbpath "$rpm_database" --initdb
  rpmkeys --dbpath "$rpm_database" --import "$rpm_public_key"
}

rpm_verify() {
  local package=$1 verification
  verification=$(LC_ALL=C rpmkeys --dbpath "$rpm_database" --checksig --verbose "$package") || {
    echo "RPM signature verification failed: $package" >&2; return 1;
  }
  if [[ ! $verification =~ (Signature|signature).*OK || $verification =~ (NOKEY|NOTTRUSTED|NOTFOUND|BAD) ]]; then
    echo "RPM is not signed by the pinned key: $package" >&2
    return 1
  fi
}
