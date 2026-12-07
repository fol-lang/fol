use std::cell::RefCell;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendProgressEvent {
    Codegen,
    RuntimeCompiling {
        target: String,
    },
    RuntimeCached {
        target: String,
    },
    AuxCrateCompiling {
        name: String,
    },
    CompileAndLink {
        product: &'static str,
        target: String,
    },
    WasmLink {
        target: String,
    },
    FirmwareLink {
        board: String,
    },
    ArchiveLink {
        target: String,
    },
}

type Observer = Box<dyn FnMut(&BackendProgressEvent)>;

thread_local! {
    static OBSERVER: RefCell<Option<Observer>> = RefCell::new(None);
}

pub(crate) fn notify(event: BackendProgressEvent) {
    OBSERVER.with(|slot| {
        if let Some(observer) = slot.borrow_mut().as_mut() {
            observer(&event);
        }
    });
}

struct ObserverGuard {
    previous: Option<Observer>,
}

impl Drop for ObserverGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        OBSERVER.with(|slot| {
            *slot.borrow_mut() = previous;
        });
    }
}

pub fn with_progress_observer<F, R>(
    observer: impl FnMut(&BackendProgressEvent) + 'static,
    f: F,
) -> R
where
    F: FnOnce() -> R,
{
    let previous = OBSERVER.with(|slot| slot.borrow_mut().replace(Box::new(observer)));
    let _guard = ObserverGuard { previous };
    f()
}
