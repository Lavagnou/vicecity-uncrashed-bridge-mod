// SPDX-License-Identifier: GPL-3.0-or-later
//! Console commands for this run only, through `KismetSystemLibrary::ExecuteConsoleCommand`
//! (console variables set this way are not saved to the player's configuration).

use crate::ue::call::{Call, TArrayRaw, fstring};
use crate::ue::{UObjectPtr, Ue};

/// Share of the 3D image rendered while drawn off screen: the client never shows it, only the
/// OSD drawn on top of it is read (at the full size).
pub const OFF_SCREEN_RENDER: &str = "r.ScreenPercentage 10";

/// Turns the drawing of the 3D world on or off (`GameplayStatics::SetEnableWorldRendering`), the
/// UI still drawn; `ctx` is any live object of the world. False when the function is missing.
pub fn world_rendering(ue: &Ue, ctx: UObjectPtr, enable: bool) -> bool {
    let (Some(lib), Some(cdo)) = (
        ue.find_class("GameplayStatics"),
        ue.find_path("/Script/Engine.Default__GameplayStatics"),
    ) else {
        return false;
    };
    let Some(mut c) = Call::new(ue, lib, "SetEnableWorldRendering") else {
        return false;
    };
    c.set("WorldContextObject", ctx.0).set("bEnable", enable);
    // SAFETY: game thread (bridge tick); static function on its default object.
    unsafe { c.invoke(cdo) }
}

/// Runs `command`; `ctx` is any live object of the world. False when the function is missing.
pub fn run(ue: &Ue, ctx: UObjectPtr, command: &str) -> bool {
    let (Some(k), Some(cdo)) = (
        ue.find_class("KismetSystemLibrary"),
        ue.find_path("/Script/Engine.Default__KismetSystemLibrary"),
    ) else {
        return false;
    };
    let Some(mut c) = Call::new(ue, k, "ExecuteConsoleCommand") else {
        return false;
    };
    let text = fstring(command);
    c.set("WorldContextObject", ctx.0)
        .set("Command", TArrayRaw::of(&text))
        .set("SpecificPlayer", 0usize);
    // SAFETY: game thread; the FString points into `text`, alive during the call.
    unsafe { c.invoke(cdo) };
    true
}
