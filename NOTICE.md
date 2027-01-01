# Namvan legal notices

Copyright © 2026-2027 Debi Kurnia (Namvan contributions)

Namvan is free software. You may redistribute it and modify it under the GNU General Public License, **version 3 only** (`GPL-3.0-only`), as published by the Free Software Foundation. See [LICENSE](LICENSE) and the additional terms below.

Namvan comes with **no warranty**, to the extent permitted by law, not even the implied warranty of merchantability or fitness for a particular purpose.

Namvan is a modified version of Tilik 0.2.0. Debi Kurnia began adapting it on 31 December 2026. The original Tilik code retains its [MIT notice](THIRD_PARTY.md#tilik-020). The terms below apply to the Namvan contributions, not to third-party material used under its own license. They do not revoke the MIT permissions on earlier copies of Namvan through commit `d98fee3`.

## Additional terms under section 7 of GNU GPL version 3

These terms apply to Namvan contributions in files that refer to this notice.

1. **Attribution (§7b).** Preserve the copyright notice above in source files that carry it. In the Appropriate Legal Notices of modified versions you convey, including the About section of the help screen and the long version output, give credit with the line “Based on Namvan by Debi Kurnia”.
2. **Origin (§7c).** Do not misrepresent the origin of Namvan. Clearly identify modified versions as modified; do not present them as the original.
3. **Publicity (§7d).** Do not use the author's name to promote a modified version without written permission. This does not restrict factual attribution.
4. **Trademarks (§7e).** No trademark rights in the Namvan name or logo are granted under this license. See [TRADEMARKS.md](TRADEMARKS.md).

## Source code

The official repository is [ElysiumXorg/Namvan](https://github.com/ElysiumXorg/Namvan). Each CI binary package includes `source.tar.gz` from the same commit, including the Cargo manifest, lockfile and build and installation scripts. Extract it, enter `namvan-source/` and run `cargo build --locked --release` with Rust and Cargo installed.
