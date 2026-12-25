#!/usr/bin/env bash
# release/published.sh — is this version already released? The release workflows ask it before they
# build, so a version is published once, a rerun publishes nothing twice, and a version that already
# exists is never overwritten (the project-release skill).
#
#   bash scripts/release/published.sh <kind> <name> <version>
#
#   kind             name                                   asks
#   npm              the package, such as @acme/ui          NPM_REGISTRY (https://registry.npmjs.org)
#   crate            the crate                              CRATES_URL (https://crates.io)
#   pypi             the project                            PYPI_URL (https://pypi.org)
#   image            the image, such as ghcr.io/acme/tool   its registry; docker.io for a bare name
#   github-release   the repository, as owner/name          GITHUB_API_URL; the version is the tag
#
# It prints `published` or `new` and exits 0. The registry's HTTP status decides: 200 is published,
# 404 is new, and any other answer stops with exit 1, because a check that guesses would publish twice
# or skip a release. Credentials, when the package is private: NPM_TOKEN for npm, REGISTRY_USER and
# REGISTRY_PASSWORD for an image, GH_TOKEN or GITHUB_TOKEN for a release.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"

(( $# == 3 )) || die "usage: published.sh <npm|crate|pypi|image|github-release> <name> <version>"
kind=$1 name=$2 version=$3
[[ $version =~ ^[A-Za-z0-9][A-Za-z0-9._/-]*$ ]] || die "'$version' is not a version or tag"
require_tools curl jq

UA="project-setup-release-check"   # crates.io refuses a request without a User-Agent
headers=$(mktemp); trap 'rm -f "$headers"' EXIT

# status <url> [curl args…] — the HTTP status of a GET, its headers kept in $headers. 000 means no
# answer at all. curl retries a timeout or a 5xx answer three times before it reports one.
status() {
  local url=$1; shift
  curl -sS -o /dev/null -D "$headers" -w '%{http_code}' --retry 3 --max-time 30 -A "$UA" "$@" "$url" 2>/dev/null || true
}
# answer <status> <what> — print the verdict for 200 and 404, stop on anything else.
answer() {
  case $1 in
    200) echo published ;;
    404) echo new ;;
    *) die "$2 answered HTTP ${1:-000}, so it is not known whether $name $version is published; nothing was decided" ;;
  esac
}

case $kind in
  npm)
    registry=${NPM_REGISTRY:-https://registry.npmjs.org}; registry=${registry%/}
    auth=(); [[ -z ${NPM_TOKEN:-} ]] || auth=(-H "Authorization: Bearer $NPM_TOKEN")
    encoded=${name/\//%2F}
    if [[ $registry == https://registry.npmjs.org ]]; then
      answer "$(status "$registry/$encoded/$version" ${auth[@]+"${auth[@]}"})" "$registry"
    else
      # Other registries, GitHub Packages among them, serve the package document only.
      body=$(mktemp); trap 'rm -f "$headers" "$body"' EXIT
      code=$(curl -sS -o "$body" -w '%{http_code}' --retry 3 --max-time 60 -A "$UA" ${auth[@]+"${auth[@]}"} "$registry/$encoded" 2>/dev/null || true)
      case $code in
        200) # jq -e: 0 the version is there, 1 it is not, anything else the answer is no package document.
             rc=0; jq -e --arg v "$version" 'if (type == "object" and (.versions | type) == "object") then .versions[$v] else error("no package document") end' "$body" >/dev/null 2>&1 || rc=$?
             case $rc in 0) echo published ;; 1) echo new ;; *) die "$registry answered 200 without a package document for $name" ;; esac ;;
        *) answer "$code" "$registry" ;;
      esac
    fi ;;
  crate)
    url=${CRATES_URL:-https://crates.io}; url=${url%/}
    answer "$(status "$url/api/v1/crates/$name/$version")" "$url" ;;
  pypi)
    url=${PYPI_URL:-https://pypi.org}; url=${url%/}
    # PyPI redirects a name spelled another way (Acme_API) to its normal form, so follow it.
    answer "$(status "$url/pypi/$name/$version/json" -L)" "$url" ;;
  image)
    # <host>/<repository>; a bare name such as alpine or acme/tool lives on Docker Hub.
    host=${name%%/*} repo=${name#*/}
    if [[ $name != */* || ( $host != *.* && $host != *:* && $host != localhost ) ]]; then host=docker.io repo=$name; fi
    [[ $host != docker.io ]] || { host=registry-1.docker.io; [[ $repo == */* ]] || repo="library/$repo"; }
    accept=(-H 'Accept: application/vnd.oci.image.index.v1+json' -H 'Accept: application/vnd.docker.distribution.manifest.list.v2+json'
            -H 'Accept: application/vnd.oci.image.manifest.v1+json' -H 'Accept: application/vnd.docker.distribution.manifest.v2+json')
    manifest="https://$host/v2/$repo/manifests/$version"
    code=$(status "$manifest" --head "${accept[@]}")
    if [[ $code == 401 ]]; then
      # The registry names where to get a token: WWW-Authenticate: Bearer realm="…",service="…",scope="…".
      challenge=$(tr -d '\r' < "$headers" | sed -n 's/^www-authenticate: *Bearer *//Ip' | awk 'NR==1')
      [[ -n $challenge ]] || die "$host refused the request without saying how to sign in"
      field() { sed -n "s/.*$1=\"\([^\"]*\)\".*/\1/p" <<<"$challenge"; }
      realm=$(field realm) service=$(field service) scope=$(field scope)
      [[ -n $realm ]] || die "$host asked for a token without naming where to get one"
      login=(); [[ -z ${REGISTRY_USER:-} ]] || login=(-u "$REGISTRY_USER:${REGISTRY_PASSWORD:-}")
      token=$(curl -fsS --retry 3 --max-time 30 -A "$UA" ${login[@]+"${login[@]}"} -G "$realm" \
        ${service:+--data-urlencode "service=$service"} --data-urlencode "scope=${scope:-repository:$repo:pull}" 2>/dev/null \
        | jq -er '.token // .access_token') || die "$host gave no token for $repo; a private image needs REGISTRY_USER and REGISTRY_PASSWORD"
      code=$(status "$manifest" --head "${accept[@]}" -H "Authorization: Bearer $token")
    fi
    answer "$code" "$host" ;;
  github-release)
    [[ $name =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] || die "'$name' is not a repository, as owner/name"
    api=${GITHUB_API_URL:-https://api.github.com}; api=${api%/}
    token=${GH_TOKEN:-${GITHUB_TOKEN:-}}
    auth=(); [[ -z $token ]] || auth=(-H "Authorization: Bearer $token")
    answer "$(status "$api/repos/$name/releases/tags/$version" -H 'Accept: application/vnd.github+json' ${auth[@]+"${auth[@]}"})" "$api" ;;
  *) die "unknown kind $kind; one of: npm crate pypi image github-release" ;;
esac
