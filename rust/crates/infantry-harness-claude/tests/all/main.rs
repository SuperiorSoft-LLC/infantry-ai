// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! One integration-test binary for infantry-harness-claude: each module is one former `tests/<name>.rs` file, so the crate links once.

mod common;
mod launch;
mod live;
mod live_trust;
mod resume;
mod translator;
