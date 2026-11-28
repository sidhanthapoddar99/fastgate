#!/usr/bin/env bash
# [ADAPT] the host apps — name → port → command. The ONE source for --help, --dry-run, and the run.
# Emitted as strings so help/dry-run print EXACTLY what runs (ports resolve from .env once loaded).
# `db` and `stop` are `ctl dev` subcommands, so no app takes either name.
# fast-gate ships one command-line program and no server, so no app runs under `ctl dev` yet.
app_names() { :; }
# port_of VAR — the value from .env. Under --help the env may be absent: print the key name instead of dying.
port_of()   { local v="$1"; if [[ -n "${!v:-}" ]]; then echo "${!v}"; elif [[ "${HELP_MODE:-0}" == 1 ]]; then echo "\$$v"; else die "$v is blank in .env"; fi; }
app_port()  { die "unknown app '$1' — ctl dev runs no app in this repo"; }
app_cmd()   { die "unknown app '$1' — ctl dev runs no app in this repo"; }

app_tools() { printf '%s\n' curl; }

app_ready_cmd() { die "unknown app '$1' — ctl dev runs no app in this repo"; }

app_ready_timeout() { printf '%s\n' 30; }
