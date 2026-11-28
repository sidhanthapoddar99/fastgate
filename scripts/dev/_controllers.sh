#!/usr/bin/env bash

# No app in this repo needs a managed controller, so no name is returned.
controller_names() { :; }
controller_command() { app_cmd "$1"; }
controller_probe() { app_ready_cmd "$1"; }
controller_timeout() { app_ready_timeout "$1"; }
