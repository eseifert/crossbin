#!/bin/sh
# Stands in for an emulator. Tests link to this file and put the behaviour
# into a second file: executing a script that was only just written fails with
# "Text file busy" when another thread forks at the wrong moment.
. "$0.body"
