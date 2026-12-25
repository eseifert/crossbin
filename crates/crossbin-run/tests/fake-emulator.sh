#!/bin/sh
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Stands in for an emulator. Tests link to this file and put the behaviour
# into a second file: executing a script that was only just written fails with
# "Text file busy" when another thread forks at the wrong moment.
. "$0.body"
