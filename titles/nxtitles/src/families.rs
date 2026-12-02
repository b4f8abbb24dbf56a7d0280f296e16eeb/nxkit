//! The engine families, then the graphics families, each behind its feature.
//!
//! `tools/gen_title_registry.py` writes this file from the folders. Do not edit it.

use nxtitle::Family;

/// The engine families, then the graphics families, each behind its feature.
pub(crate) fn all() -> Vec<&'static dyn Family> {
    vec![
        #[cfg(feature = "engine-4a")]
        &nxengine_4a::ENGINE,
        #[cfg(feature = "engine-4j")]
        &nxengine_4j::ENGINE,
        #[cfg(feature = "engine-abare")]
        &nxengine_abare::ENGINE,
        #[cfg(feature = "engine-agl")]
        &nxengine_agl::ENGINE,
        #[cfg(feature = "engine-anvil")]
        &nxengine_anvil::ENGINE,
        #[cfg(feature = "engine-arcadix")]
        &nxengine_arcadix::ENGINE,
        #[cfg(feature = "engine-aspyr")]
        &nxengine_aspyr::ENGINE,
        #[cfg(feature = "engine-atlus")]
        &nxengine_atlus::ENGINE,
        #[cfg(feature = "engine-bakesale")]
        &nxengine_bakesale::ENGINE,
        #[cfg(feature = "engine-baseengine")]
        &nxengine_baseengine::ENGINE,
        #[cfg(feature = "engine-basso")]
        &nxengine_basso::ENGINE,
        #[cfg(feature = "engine-bezel")]
        &nxengine_bezel::ENGINE,
        #[cfg(feature = "engine-bl")]
        &nxengine_bl::ENGINE,
        #[cfg(feature = "engine-blizzard")]
        &nxengine_blizzard::ENGINE,
        #[cfg(feature = "engine-blizzard-d2r")]
        &nxengine_blizzard_d2r::ENGINE,
        #[cfg(feature = "engine-brace-yourself")]
        &nxengine_brace_yourself::ENGINE,
        #[cfg(feature = "engine-camelot")]
        &nxengine_camelot::ENGINE,
        #[cfg(feature = "engine-capcom-dmc3")]
        &nxengine_capcom_dmc3::ENGINE,
        #[cfg(feature = "engine-carbon")]
        &nxengine_carbon::ENGINE,
        #[cfg(feature = "engine-cathode")]
        &nxengine_cathode::ENGINE,
        #[cfg(feature = "engine-clover")]
        &nxengine_clover::ENGINE,
        #[cfg(feature = "engine-cornfox")]
        &nxengine_cornfox::ENGINE,
        #[cfg(feature = "engine-creation")]
        &nxengine_creation::ENGINE,
        #[cfg(feature = "engine-criterion")]
        &nxengine_criterion::ENGINE,
        #[cfg(feature = "engine-cyberconnect2")]
        &nxengine_cyberconnect2::ENGINE,
        #[cfg(feature = "engine-digital-eclipse")]
        &nxengine_digital_eclipse::ENGINE,
        #[cfg(feature = "engine-dimps")]
        &nxengine_dimps::ENGINE,
        #[cfg(feature = "engine-drinkbox")]
        &nxengine_drinkbox::ENGINE,
        #[cfg(feature = "engine-ea")]
        &nxengine_ea::ENGINE,
        #[cfg(feature = "engine-falcom")]
        &nxengine_falcom::ENGINE,
        #[cfg(feature = "engine-fenrir")]
        &nxengine_fenrir::ENGINE,
        #[cfg(feature = "engine-firaxis")]
        &nxengine_firaxis::ENGINE,
        #[cfg(feature = "engine-fna")]
        &nxengine_fna::ENGINE,
        #[cfg(feature = "engine-foundation")]
        &nxengine_foundation::ENGINE,
        #[cfg(feature = "engine-fromsoftware")]
        &nxengine_fromsoftware::ENGINE,
        #[cfg(feature = "engine-frostbite")]
        &nxengine_frostbite::ENGINE,
        #[cfg(feature = "engine-fusion")]
        &nxengine_fusion::ENGINE,
        #[cfg(feature = "engine-fuzz")]
        &nxengine_fuzz::ENGINE,
        #[cfg(feature = "engine-game-atelier")]
        &nxengine_game_atelier::ENGINE,
        #[cfg(feature = "engine-gamefreak")]
        &nxengine_gamefreak::ENGINE,
        #[cfg(feature = "engine-gamemaker")]
        &nxengine_gamemaker::ENGINE,
        #[cfg(feature = "engine-gb-online")]
        &nxengine_gb_online::ENGINE,
        #[cfg(feature = "engine-gba-emulator")]
        &nxengine_gba_emulator::ENGINE,
        #[cfg(feature = "engine-gba-online")]
        &nxengine_gba_online::ENGINE,
        #[cfg(feature = "engine-genesis-online")]
        &nxengine_genesis_online::ENGINE,
        #[cfg(feature = "engine-gfd")]
        &nxengine_gfd::ENGINE,
        #[cfg(feature = "engine-giants")]
        &nxengine_giants::ENGINE,
        #[cfg(feature = "engine-grezzo")]
        &nxengine_grezzo::ENGINE,
        #[cfg(feature = "engine-hagi")]
        &nxengine_hagi::ENGINE,
        #[cfg(feature = "engine-hal")]
        &nxengine_hal::ENGINE,
        #[cfg(feature = "engine-halley")]
        &nxengine_halley::ENGINE,
        #[cfg(feature = "engine-heaps")]
        &nxengine_heaps::ENGINE,
        #[cfg(feature = "engine-hedgehog")]
        &nxengine_hedgehog::ENGINE,
        #[cfg(feature = "engine-idtech4")]
        &nxengine_idtech4::ENGINE,
        #[cfg(feature = "engine-idtech6")]
        &nxengine_idtech6::ENGINE,
        #[cfg(feature = "engine-inti")]
        &nxengine_inti::ENGINE,
        #[cfg(feature = "engine-intsys")]
        &nxengine_intsys::ENGINE,
        #[cfg(feature = "engine-kex")]
        &nxengine_kex::ENGINE,
        #[cfg(feature = "engine-konjak")]
        &nxengine_konjak::ENGINE,
        #[cfg(feature = "engine-kt-engine")]
        &nxengine_kt_engine::ENGINE,
        #[cfg(feature = "engine-ktgl")]
        &nxengine_ktgl::ENGINE,
        #[cfg(feature = "engine-larian")]
        &nxengine_larian::ENGINE,
        #[cfg(feature = "engine-level5")]
        &nxengine_level5::ENGINE,
        #[cfg(feature = "engine-liquid")]
        &nxengine_liquid::ENGINE,
        #[cfg(feature = "engine-love")]
        &nxengine_love::ENGINE,
        #[cfg(feature = "engine-m2")]
        &nxengine_m2::ENGINE,
        #[cfg(feature = "engine-m2engage")]
        &nxengine_m2engage::ENGINE,
        #[cfg(feature = "engine-marvelous")]
        &nxengine_marvelous::ENGINE,
        #[cfg(feature = "engine-mercurysteam")]
        &nxengine_mercurysteam::ENGINE,
        #[cfg(feature = "engine-monogame")]
        &nxengine_monogame::ENGINE,
        #[cfg(feature = "engine-monolith")]
        &nxengine_monolith::ENGINE,
        #[cfg(feature = "engine-mossmouth")]
        &nxengine_mossmouth::ENGINE,
        #[cfg(feature = "engine-mt-framework")]
        &nxengine_mt_framework::ENGINE,
        #[cfg(feature = "engine-mvgl")]
        &nxengine_mvgl::ENGINE,
        #[cfg(feature = "engine-nes-online")]
        &nxengine_nes_online::ENGINE,
        #[cfg(feature = "engine-next-level")]
        &nxengine_next_level::ENGINE,
        #[cfg(feature = "engine-nicalis")]
        &nxengine_nicalis::ENGINE,
        #[cfg(feature = "engine-nintendo-2d")]
        &nxengine_nintendo_2d::ENGINE,
        #[cfg(feature = "engine-nintendo-wii")]
        &nxengine_nintendo_wii::ENGINE,
        #[cfg(feature = "engine-onyx")]
        &nxengine_onyx::ENGINE,
        #[cfg(feature = "engine-phx")]
        &nxengine_phx::ENGINE,
        #[cfg(feature = "engine-phyre")]
        &nxengine_phyre::ENGINE,
        #[cfg(feature = "engine-platinum")]
        &nxengine_platinum::ENGINE,
        #[cfg(feature = "engine-rage")]
        &nxengine_rage::ENGINE,
        #[cfg(feature = "engine-re-engine")]
        &nxengine_re_engine::ENGINE,
        #[cfg(feature = "engine-redengine")]
        &nxengine_redengine::ENGINE,
        #[cfg(feature = "engine-redengine4")]
        &nxengine_redengine4::ENGINE,
        #[cfg(feature = "engine-rei")]
        &nxengine_rei::ENGINE,
        #[cfg(feature = "engine-renderdragon")]
        &nxengine_renderdragon::ENGINE,
        #[cfg(feature = "engine-retro")]
        &nxengine_retro::ENGINE,
        #[cfg(feature = "engine-shinen")]
        &nxengine_shinen::ENGINE,
        #[cfg(feature = "engine-snes-online")]
        &nxengine_snes_online::ENGINE,
        #[cfg(feature = "engine-snowdrop")]
        &nxengine_snowdrop::ENGINE,
        #[cfg(feature = "engine-sora")]
        &nxengine_sora::ENGINE,
        #[cfg(feature = "engine-source")]
        &nxengine_source::ENGINE,
        #[cfg(feature = "engine-square-enix")]
        &nxengine_square_enix::ENGINE,
        #[cfg(feature = "engine-steamworld")]
        &nxengine_steamworld::ENGINE,
        #[cfg(feature = "engine-sumo")]
        &nxengine_sumo::ENGINE,
        #[cfg(feature = "engine-super-evil")]
        &nxengine_super_evil::ENGINE,
        #[cfg(feature = "engine-supergiant")]
        &nxengine_supergiant::ENGINE,
        #[cfg(feature = "engine-team-bondi")]
        &nxengine_team_bondi::ENGINE,
        #[cfg(feature = "engine-telltale")]
        &nxengine_telltale::ENGINE,
        #[cfg(feature = "engine-the-forge")]
        &nxengine_the_forge::ENGINE,
        #[cfg(feature = "engine-tomcreate")]
        &nxengine_tomcreate::ENGINE,
        #[cfg(feature = "engine-traveller")]
        &nxengine_traveller::ENGINE,
        #[cfg(feature = "engine-trinity")]
        &nxengine_trinity::ENGINE,
        #[cfg(feature = "engine-two-tribes")]
        &nxengine_two_tribes::ENGINE,
        #[cfg(feature = "engine-typemoon")]
        &nxengine_typemoon::ENGINE,
        #[cfg(feature = "engine-ubiart")]
        &nxengine_ubiart::ENGINE,
        #[cfg(feature = "engine-unity")]
        &nxengine_unity::ENGINE,
        #[cfg(feature = "engine-unreal")]
        &nxengine_unreal::ENGINE,
        #[cfg(feature = "engine-unreal3")]
        &nxengine_unreal3::ENGINE,
        #[cfg(feature = "engine-vanillaware")]
        &nxengine_vanillaware::ENGINE,
        #[cfg(feature = "engine-visual-concepts")]
        &nxengine_visual_concepts::ENGINE,
        #[cfg(feature = "engine-vrender")]
        &nxengine_vrender::ENGINE,
        #[cfg(feature = "engine-wayforward")]
        &nxengine_wayforward::ENGINE,
        #[cfg(feature = "engine-wube")]
        &nxengine_wube::ENGINE,
        #[cfg(feature = "engine-yacht-club")]
        &nxengine_yacht_club::ENGINE,
        #[cfg(feature = "graphics-nvn")]
        &nxgraphics_nvn::GRAPHICS,
        #[cfg(feature = "graphics-opengl")]
        &nxgraphics_opengl::GRAPHICS,
        #[cfg(feature = "graphics-vulkan")]
        &nxgraphics_vulkan::GRAPHICS,
    ]
}
