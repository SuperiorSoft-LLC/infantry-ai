// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! Owner-facing notices: the notification bus with presenters, attention items, owner questions, pending prompts
//! (tool approvals and blocking questions) with approval rules, and device notify with sounds.
pub mod approvals;
pub mod attention;
pub mod hub;
pub mod milestones;
pub mod owner_notices;
pub mod prompt_forward;
pub mod prompts;
pub mod push;
pub mod questions;
pub mod requests;
pub mod units;
pub mod wake;
