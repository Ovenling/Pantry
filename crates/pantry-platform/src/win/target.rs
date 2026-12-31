//! Winit's file-only receiver is disabled for Pantry shelves. Handle files,
//! text, images and Pantry's own grouped offers on the same OLE target.
use super::data;
use crate::{Event, Reporter};
use std::{cell::Cell, rc::Rc};
use windows::{
    Win32::{
        Foundation::{E_POINTER, HWND, POINT, POINTL},
        Graphics::Gdi::ScreenToClient,
        System::{
            Com::IDataObject,
            Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl},
            SystemServices::MODIFIERKEYS_FLAGS,
        },
        UI::HiDpi::GetDpiForWindow,
    },
    core::{Ref, Result, implement},
};

#[implement(IDropTarget)]
struct Target {
    hwnd: HWND,
    reporter: Reporter,
    dragging: Rc<Cell<bool>>,
    allowed: Cell<bool>,
    next_id: Cell<u64>,
}

pub fn create(hwnd: HWND, reporter: Reporter, dragging: Rc<Cell<bool>>) -> IDropTarget {
    Target {
        hwnd,
        reporter,
        dragging,
        allowed: Cell::new(false),
        next_id: Cell::new(0),
    }
    .into()
}

impl Target {
    fn position(&self, point: &POINTL) -> Option<[f64; 2]> {
        let mut local = POINT {
            x: point.x,
            y: point.y,
        };
        // SAFETY: the window remains registered while OLE invokes this callback.
        // ScreenToClient writes one POINT into local.
        let dpi = unsafe {
            if !ScreenToClient(self.hwnd, &mut local).as_bool() {
                return None;
            }
            GetDpiForWindow(self.hwnd)
        };
        (dpi != 0).then(|| {
            let scale = 96.0 / f64::from(dpi);
            [f64::from(local.x) * scale, f64::from(local.y) * scale]
        })
    }

    fn hover(&self, point: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        // SAFETY: OLE supplies a writable in/out effect for the duration of the call.
        let effect = unsafe { effect.as_mut() }.ok_or(E_POINTER)?;
        let position = if self.allowed.get() && effect.contains(DROPEFFECT_COPY) {
            self.position(point)
        } else {
            None
        };
        *effect = if position.is_some() {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        };
        self.reporter.emit(Event::Hover(position));
        Ok(())
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        object: Ref<'_, IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        // A drag back to its source shelf must never insert a second copy.
        self.allowed
            .set(!self.dragging.get() && object.as_ref().is_some_and(data::supported));
        self.hover(point, effect)
    }
    fn DragOver(
        &self,
        _: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        self.hover(point, effect)
    }
    fn DragLeave(&self) -> Result<()> {
        self.allowed.set(false);
        self.reporter.emit(Event::Hover(None));
        Ok(())
    }
    fn Drop(
        &self,
        object: Ref<'_, IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        // SAFETY: OLE owns the in/out effect until we return. No pointer or
        // borrow of it escapes the callback.
        let effect = unsafe { effect.as_mut() }.ok_or(E_POINTER)?;
        let eligible = self.allowed.replace(false) && effect.contains(DROPEFFECT_COPY);
        *effect = DROPEFFECT_NONE;
        self.reporter.emit(Event::Hover(None));
        if eligible && let (Some(object), Some(position)) = (object.as_ref(), self.position(point))
        {
            let id = self.next_id.get().wrapping_add(1);
            self.next_id.set(id);
            self.reporter.emit(Event::DropStarted { id, position });
            let result = data::incoming(object);
            if result.is_ok() {
                *effect = DROPEFFECT_COPY;
            }
            self.reporter.emit(Event::DropFinished { id, result });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::Apartment;
    use pantry_core::Content;
    use pantry_transfer::Offer;
    use std::sync::{Arc, mpsc};
    use windows::Win32::{System::Ole::DROPEFFECT_MOVE, UI::WindowsAndMessaging::GetDesktopWindow};

    #[test]
    fn ole_drop_correlates_events_and_refuses_self_and_move_only_drags() {
        let _ole = Apartment::init().unwrap();
        let (tx, rx) = mpsc::sync_channel(8);
        let reporter = Reporter {
            tx,
            feedback: Arc::default(),
            repaint: Arc::default(),
            overflow: Arc::default(),
            failure: Arc::new(|_| {}),
        };
        let dragging = Rc::new(Cell::new(true));
        // SAFETY: borrow the desktop only for coordinate conversion. No
        // system drop registration, actual pointer or clipboard is touched.
        let desktop = unsafe { GetDesktopWindow() };
        let target = create(desktop, reporter, dragging.clone());
        let offer = Offer::from_content(&Content::text("hello").unwrap()).unwrap();
        let data = data::outgoing(offer).unwrap();
        let point = POINTL { x: 40, y: 60 };
        let mut effect = DROPEFFECT_COPY;
        // SAFETY: invoke our in-process target with a live object and writable effect.
        unsafe {
            target
                .DragEnter(&data, MODIFIERKEYS_FLAGS(0), point, &mut effect)
                .unwrap();
            assert_eq!(effect, DROPEFFECT_NONE);
            target.DragLeave().unwrap();
            dragging.set(false);
            effect = DROPEFFECT_MOVE;
            target
                .DragEnter(&data, MODIFIERKEYS_FLAGS(0), point, &mut effect)
                .unwrap();
            assert_eq!(effect, DROPEFFECT_NONE);
            target.DragLeave().unwrap();
            assert!(rx.try_recv().is_err());
            effect = DROPEFFECT_COPY;
            target
                .DragEnter(&data, MODIFIERKEYS_FLAGS(0), point, &mut effect)
                .unwrap();
            assert_eq!(effect, DROPEFFECT_COPY);
            target
                .Drop(&data, MODIFIERKEYS_FLAGS(0), point, &mut effect)
                .unwrap();
        }
        assert_eq!(effect, DROPEFFECT_COPY);
        let Event::DropStarted { id, .. } = rx.try_recv().unwrap() else {
            panic!("missing drop start")
        };
        let Event::DropFinished {
            id: finished,
            result,
        } = rx.try_recv().unwrap()
        else {
            panic!("missing drop result")
        };
        assert_eq!(id, finished);
        assert_eq!(result.unwrap().0[0].1, b"hello");
        assert!(rx.try_recv().is_err());
    }
}
