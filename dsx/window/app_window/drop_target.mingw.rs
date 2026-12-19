//! Files dropped on a task window from Explorer.
//!
//! Each task window is an OLE drop target. A drop of files hands their paths to the window
//! host's [`DropHandler`], which sends them on without making the window wait; where each
//! file goes is the subsystem's. Folders are left out; only files cross.

use std::path::PathBuf;
use std::sync::Arc;

use windows::core::{implement, Ref, Result as ComResult};
use windows::Win32::Foundation::{HWND, POINTL};
use windows::Win32::System::Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, OleInitialize, RegisterDragDrop, ReleaseStgMedium,
    RevokeDragDrop, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

/// What happens to the files dropped on the window of a task: `(task_id, paths)`.
pub type DropHandler = Arc<dyn Fn(i32, Vec<PathBuf>) + Send + Sync>;

/// Makes this thread able to take drops. Called once on the window thread, before any
/// window is registered; an error means the windows take no drops.
pub fn prepare_thread() -> Result<(), String> {
    // SAFETY: called on the window thread, which then runs a message loop.
    unsafe { OleInitialize(None) }
        .map_err(|e| format!("the windows cannot take dropped files: {e}"))
}

/// Registers `hwnd`, the window of `task_id`, as a drop target that hands what is dropped to
/// `handler`.
pub fn register(hwnd: isize, task_id: i32, handler: DropHandler) -> Result<(), String> {
    let target: IDropTarget = DropTarget { task_id, handler }.into();
    // SAFETY: a window of this thread, and a target COM keeps alive while it is registered.
    unsafe { RegisterDragDrop(HWND(hwnd as *mut _), &target) }
        .map_err(|e| format!("task {task_id}'s window cannot take dropped files: {e}"))
}

/// Takes `hwnd` off the drop targets, as it closes.
pub fn revoke(hwnd: isize) {
    // SAFETY: a window of this thread; one never registered only fails.
    let _ = unsafe { RevokeDragDrop(HWND(hwnd as *mut _)) };
}

#[implement(IDropTarget)]
struct DropTarget {
    task_id: i32,
    handler: DropHandler,
}

/// The paths of the files in `data`, if it carries files (`CF_HDROP`).
fn dropped_paths(data: &IDataObject) -> Option<Vec<PathBuf>> {
    let format = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: a valid FORMATETC; the medium is released below.
    let mut medium = unsafe { data.GetData(&format) }.ok()?;
    // SAFETY: a CF_HDROP medium holds an HDROP in its global handle.
    let drop = HDROP(unsafe { medium.u.hGlobal.0 });
    // SAFETY: asking for the count with no buffer.
    let count = unsafe { DragQueryFileW(drop, u32::MAX, None) };
    let mut paths = Vec::with_capacity(count as usize);
    for index in 0..count {
        // SAFETY: asking for the length of one name, then the name into a buffer that holds it.
        let len = unsafe { DragQueryFileW(drop, index, None) } as usize;
        let mut name = vec![0u16; len + 1];
        let written = unsafe { DragQueryFileW(drop, index, Some(&mut name)) } as usize;
        paths.push(PathBuf::from(String::from_utf16_lossy(&name[..written])));
    }
    // SAFETY: the medium GetData gave, released once.
    unsafe { ReleaseStgMedium(&mut medium) };
    Some(paths)
}

/// The effect a drag over the window has: a copy when it carries files.
fn effect_of(data: Option<&IDataObject>) -> DROPEFFECT {
    match data.and_then(dropped_paths) {
        Some(paths) if !paths.is_empty() => DROPEFFECT_COPY,
        _ => DROPEFFECT_NONE,
    }
}

impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(
        &self,
        data: Ref<'_, IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        _point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> ComResult<()> {
        if !effect.is_null() {
            // SAFETY: OLE passes a valid effect to write.
            unsafe { *effect = effect_of(data.as_ref()) };
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _keys: MODIFIERKEYS_FLAGS,
        _point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> ComResult<()> {
        if !effect.is_null() {
            // SAFETY: OLE passes a valid effect to write; it keeps the one DragEnter chose when
            // the target says copy, which every drag of files gets.
            unsafe { *effect = DROPEFFECT_COPY };
        }
        Ok(())
    }

    fn DragLeave(&self) -> ComResult<()> {
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<'_, IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        _point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> ComResult<()> {
        let paths = data.as_ref().and_then(dropped_paths).unwrap_or_default();
        if !effect.is_null() {
            // SAFETY: OLE passes a valid effect to write.
            unsafe {
                *effect = if paths.is_empty() {
                    DROPEFFECT_NONE
                } else {
                    DROPEFFECT_COPY
                }
            };
        }
        if !paths.is_empty() {
            (self.handler)(self.task_id, paths);
        }
        Ok(())
    }
}
