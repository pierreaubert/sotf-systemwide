#!/usr/bin/env bash
# Check out the sibling workspaces this repo's Cargo.toml reaches via
# `../` path dependencies, at the revisions pinned by the all_of_sotf
# superproject gitlinks. Update a pin here when the superproject moves
# that gitlink. Modelled on autoeq/scripts/checkout_ci_siblings.sh.
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
sibling_root=$(dirname "$repo_root")
export GIT_TERMINAL_PROMPT=0

# Gitea provides the GitHub-compatible server/owner environment variables.
ci_server=${GITHUB_SERVER_URL:-https://github.com}
ci_owner=${GITHUB_REPOSITORY_OWNER:-pierreaubert}
sibling_remote_base=${ci_server%/}/$ci_owner

# name=revision pairs; revisions are all_of_sotf gitlink SHAs.
SIBLINGS=(
  "sotf-3rdparties=a34a78e8f04cc54e7f2ce402744f32438881f4ef"
  "sotf-daw=6ffc04d9d8c230388fe4756bf53f042038513f1f"
  "math-audio=a6f3e08a029e95da14cb4f198bd3de9d7a39a1b7"
  "sotf-capture=4c70dcc3c25859f7f0d7414f9ddb5477fc75b295"
  "symphonia-add-ons=c1b371b02bb13e946f3256ba6aeebdb5b105ced3"
  "sotf-midi=d0fba5364996473826cc65dc1e2e73853242c130"
  "autoeq=731a20f22a182fb0d581aea0c3ffa65dc9d2450c"
)

checkout_sibling() {
    local name=$1 revision=$2
    local destination="$sibling_root/$name"
    local remote="$sibling_remote_base/$name.git"
    if [[ -L "$destination" ]]; then
        echo "Sibling checkout is a symlink: $destination" >&2
        return 1
    fi
    if [[ -e "$destination" ]]; then
        echo "sibling $name already present, keeping it"
        return 0
    fi
    git clone --filter=blob:none "$remote" "$destination"
    git -C "$destination" checkout --detach "$revision"
}

for entry in "${SIBLINGS[@]}"; do
    checkout_sibling "${entry%%=*}" "${entry#*=}"
done
