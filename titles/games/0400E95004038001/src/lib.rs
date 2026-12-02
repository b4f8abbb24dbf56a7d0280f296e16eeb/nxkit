//! The title module of Xenoblade Chronicles 2 – Nintendo Switch 2 Edition for Nintendo Switch 2 (`0400E95004038001`).
//!
//! The game is update 3.0.1 (v0) on SDK 21.4.4 (Ounce), graphics NVN2. The engine tree names its engine: Monolith's
//! engine. The engine family is `monolith` (Monolith Soft's engine). The modules are `main`, `subsdk0`, `subsdk3` and
//! `sdk`. This module holds what the engine tree knows of the game.
//!
//! The game builds without the engine ([`BuildHooks::standalone`]): the module holds the build IDs of v0, the shader
//! split settings, the romfs marker and the run settings of the engine's `game.tsv`. The NVN function list is not a
//! hand list: the build reads the names from the modules' own strings (an empty list asks for that). All nine services
//! run on nxkit.
//!
//! The rewrite rules are data in `rules/0400E95004038001.toml`: the build row of v0, 1 function-matched rule of the
//! game from `patches.py` and the engine's SDK-wide rules for the `sdk` module (15 rules: the node area of 62 MB and
//! the 2 MB alignment of large regions, one rule per reviewed implementation, and the 64 MB node area with the 32 MB
//! alignment of the older VammManager).
//!
//! The form of the shared font is left to the core default (the TTF itself): on SDK 21 the engine serves the BFTTF form
//! when `main` imports `ScalableFontEngineHelper::Decode`, and nobody checked the imports of this game.

use nxtitle::{
    BuildHooks, Evidence, Fact, GraphicsApi, Memory, Runtime, RuntimeHooks, Service, Settings,
    Standalone, Title, TitleId,
};

/// The title module.
pub struct Xc2ns2;

/// The one instance the registry lists.
pub static XC2NS2: Xc2ns2 = Xc2ns2;

const GAME_TSV: Evidence = Evidence::Recorded {
    source: "engine tree dm/games/0400E95004038001/game.tsv and the defaults of dm/games/game.py at 442acc37",
    read: "2026-12-02",
};

/// The run settings: the values of `game.tsv`, and for a key it does not set the defaults of `game.py`. The display version is the one of the build row of v0.
const SETTINGS: Fact<Settings> = Fact::new(
    Settings {
        memory: Memory {
            reserve: 0x8_A800_0000,
            alias: 0x8_8000_0000,
            stack: 0x1000_0000,
            app_pool: 0x2_4000_0000,
            system_resource: 0x600_0000,
            ..Settings::DEFAULT.memory
        },
        display_versions: &[("8bef68ed1eebc24bf7278040e63b83f6", "3.0.1")],
        pad_layout: "full",
        ..Settings::DEFAULT
    },
    GAME_TSV,
);

/// No list here: the build reads the NVN function names from the modules.
const NVN_FUNCTIONS: Fact<&'static str> = Fact::new(
    "",
    Evidence::Unverified {
        note: "the build lists the NVN function names in the read-only data of the modules: what the game can fetch \
               through the NVN loader. A run that lists the fetched names checks the list.",
    },
);

impl BuildHooks for Xc2ns2 {
    fn standalone(&self) -> Option<Standalone> {
        Some(Standalone {
            version: 0,
            modules: &[
                ("main", "8bef68ed1eebc24bf7278040e63b83f6"),
                ("subsdk0", "593524e167fecd3c7a42a184c9da3963"),
                ("subsdk3", "07e685d1c23a77a389fd205288ae904c"),
                ("sdk", "41d4de4a3b78214ad20c896960df0e5e"),
            ],
            nvn_functions: NVN_FUNCTIONS,
            shader_groups: "/stream/=stream /sound/=sound",
            shader_groups_only: false,
            shader_note: "Xenoblade Chronicles 2 – Nintendo Switch 2 Edition shaders",
            shader_facts: None,
            romfs_marker: "/bf2.ard",
            settings: SETTINGS,
        })
    }

    fn rewrite_rules(&self) -> Option<&'static str> {
        Some(include_str!("../rules/0400E95004038001.toml"))
    }
}

/// The game builds without the engine, so nxkit runs every service.
const NXKIT: Fact<Runtime> = Fact::new(
    Runtime::Nxkit,
    Evidence::Unverified {
        note: "the game has no engine path in a standalone build. A run of the game on the Mac checks each service.",
    },
);

impl RuntimeHooks for Xc2ns2 {
    fn runtime(&self, _service: Service) -> Option<Fact<Runtime>> {
        Some(NXKIT)
    }
}

/// The graphics API of the game, as the games table of the engine tree names it.
const GRAPHICS: Fact<GraphicsApi> = Fact::new(
    GraphicsApi::Nvn,
    Evidence::Recorded {
        source: "engine tree dm/games/README.md at 442acc37: the Graphics column of the games table",
        read: "2026-12-02",
    },
);

impl Title for Xc2ns2 {
    fn id(&self) -> TitleId {
        TitleId(0x0400_E950_0403_8001)
    }

    fn name(&self) -> &'static str {
        "Xenoblade Chronicles 2 – Nintendo Switch 2 Edition"
    }

    fn engine(&self) -> &'static str {
        "monolith"
    }

    fn graphics(&self) -> Fact<GraphicsApi> {
        GRAPHICS
    }

    fn profile(&self) -> Option<&'static str> {
        Some(include_str!("../profile.toml"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nxb_profile::Profile;
    use nxb_rewrite::patches::PatchTable;

    #[test]
    fn profile_matches_the_module() {
        let p = Profile::from_toml(XC2NS2.profile().unwrap_or_default()).unwrap();
        assert_eq!(
            p.title_id.as_deref(),
            Some(XC2NS2.id().to_string().as_str())
        );
        assert_eq!(p.declared.title.as_deref(), Some(XC2NS2.name()));
        assert_eq!(p.problems(), Vec::<String>::new());
    }

    #[test]
    fn standalone_data_is_complete() {
        let s = XC2NS2.standalone().unwrap();
        assert_eq!(s.version, 0);
        assert_eq!(s.modules.len(), 4);
        assert!(s.modules.iter().all(|(_, id)| id.len() == 32));
        assert!(s.nvn_functions.value.is_empty());
        assert!(s.romfs_marker.is_empty() || s.romfs_marker.starts_with('/'));
        assert!(s.settings.evidence.is_checked());
        assert_eq!(s.settings.value.display_versions[0].0, s.modules[0].1);
        assert_eq!(XC2NS2.graphics().value, GraphicsApi::Nvn);
    }

    #[test]
    fn the_rules_hold_the_build_row() {
        let text = XC2NS2.rewrite_rules().unwrap();
        let t = PatchTable::from_toml(&[("t.toml".to_owned(), text.to_owned())]).unwrap();
        let s = XC2NS2.standalone().unwrap();
        let row = &t.gbuild["0400E95004038001"][0];
        assert_eq!(row[1], format!("v{}", s.version));
        for (name, id) in s.modules {
            assert!(row.contains(&format!("{name}={id}")), "{name}");
        }
        assert_eq!(t.cuts.values().map(Vec::len).sum::<usize>(), 0);
        assert_eq!(t.caps.values().map(Vec::len).sum::<usize>(), 0);
        let rules = |m: &str| {
            t.rules
                .get("0400E95004038001")
                .and_then(|r| r.get(m))
                .map_or(0, Vec::len)
        };
        assert_eq!(rules("sdk"), 15);
        assert_eq!(rules("main") + rules("subsdk0") + rules("subsdk3"), 1);
        assert!(t.frame.is_empty());
        assert_eq!(
            text.matches("evidence = \"engine tree ").count(),
            text.matches("[[rule]]").count()
        );
    }

    #[test]
    fn nxkit_runs_every_service() {
        let on: Vec<Service> = Service::ALL
            .into_iter()
            .filter(|s| XC2NS2.runtime(*s).map(|f| f.value) == Some(Runtime::Nxkit))
            .collect();
        assert_eq!(on, Service::ALL);
    }
}
