// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Core library for RenkuOS Modern Deskbar (`RenkuDeskbar`):
//! 6-position screen geometry, pinned-app persistence & reordering, Concept C
//! roll-over live window preview state machine, RenkuOS App Menu model,
//! 4×4 SSAA vector icons, 5-locale `.catkeys` catalog, and native zero-fork
//! Haiku/RenkuOS bridge.

pub mod autostart;
pub mod bridge;
pub mod deskbar_anim;
pub mod edge_visibility;
pub mod i18n;
pub mod icons;
pub mod instance;
pub mod live_preview;
pub mod menu;
pub mod pinned;
pub mod position;
pub mod preview;
pub mod replicants;
