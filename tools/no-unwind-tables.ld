/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 *
 * Leaves out the tables that tell how to unwind the stack, a tenth of the program. It
 * ends at once if something goes wrong, and without names of functions, nobody can read
 * a backtrace. The option force-unwind-tables=no of Rust does not work with lto.
 */
SECTIONS
{
  /DISCARD/ : { *(EXCLUDE_FILE(*crtbegin*.o *crtend*.o) .eh_frame) }
}
INSERT BEFORE .text;
