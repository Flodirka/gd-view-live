# Third-party notices

GD View Live is a functional fork of:

- Social Stream Ninja — https://github.com/steveseguin/social_stream — GPL-3.0.
- Social Stream Ninja Desktop — https://github.com/steveseguin/ssn_app — GPL-3.0.

Upstream copyright notices and license terms are preserved in `LICENSE` and in vendored source files under `desktop/`. The fork adds its own changes; no upstream authorship is claimed for them.

Bundled and referenced components retain their own licenses. The overlay pages self-host these web fonts, each under the SIL Open Font License 1.1 or Apache-2.0, in `app/thirdparty/fonts/`: Montserrat, Roboto, Oswald, Poppins, Press Start 2P, Merriweather, Playfair Display, Courier Prime, Metal Mania and Space Grotesk. See `assets/readme/NOTICES.md` for README and design assets. A full dependency license inventory is part of the release audit.

The app window (`rust/crates/app`) draws its icons from Lucide (https://lucide.dev), npm package `lucide-static` version 1.88.0, ISC License, with icons derived from Feather under the MIT License. Only the icons the window uses are vendored, unchanged, in `rust/crates/app/design/icons/` with the Lucide license file next to them.
