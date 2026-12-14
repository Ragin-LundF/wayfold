//! FW-05 "Calculate all sizes": a per-folder toggle that sizes every subfolder of the active tab's
//! folder. It reuses `size_job` (the Get Info engine) and runs at most `LANES` jobs at once on the
//! folder's pool, so a huge folder or a network share never floods the pool that also lists folders.

use crate::ui::fileops::SizeState;
use crate::ui::shell::workspace::{FolderPref, Workspace};
use gpui_kit::*;
use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

const LANES: usize = 2;

/// The running jobs for one folder. Dropping it drops the lanes, whose job tasks cancel their workers.
pub struct AllSizes {
    folder: PathBuf,
    in_flight: Rc<RefCell<HashSet<PathBuf>>>,
    _lanes: Vec<Task<()>>,
}

impl Workspace {
    pub fn all_sizes_on(&self, folder: &Path) -> bool {
        !wayfold_core::fs::is_virtual(folder) && self.prefs.folder_views.iter().any(|f| f.path == folder && f.all_sizes)
    }

    pub(crate) fn toggle_all_sizes(&mut self, cx: &mut Context<Self>) {
        let t = self.tab();
        let all_sizes = !self.all_sizes_on(&t.location);
        let pref = FolderPref { path: t.location.clone(), view: t.view, sort: t.sort, all_sizes };
        self.update_prefs(cx, |p| p.remember_folder_view(pref));
        self.sync_all_sizes(cx);
        cx.notify();
    }

    /// Runs the jobs for the active folder when its toggle is on and its listing is complete (a finished
    /// load calls this again); anything else stops them. Already sized folders are skipped.
    pub(crate) fn sync_all_sizes(&mut self, cx: &mut Context<Self>) {
        let location = self.tab().location.clone();
        let wanted = self.all_sizes_on(&location).then_some(location);
        if self.all_sizes.as_ref().map(|a| &a.folder) == wanted.as_ref() {
            return;
        }
        self.stop_all_sizes();
        let Some(folder) = wanted else { return };
        let Some(listing) = self.cache.get(&folder).filter(|l| !l.loading) else { return };
        let queue: VecDeque<PathBuf> = listing
            .entries
            .iter()
            .filter(|e| e.is_dir() && self.filters.allows(e) && !self.folder_sizes.contains_key(&e.path))
            .map(|e| e.path.clone())
            .collect();
        let queue = Rc::new(RefCell::new(queue));
        let in_flight = Rc::new(RefCell::new(HashSet::new()));
        let lanes = (0..LANES).map(|_| spawn_lane(queue.clone(), in_flight.clone(), cx)).collect();
        self.all_sizes = Some(AllSizes { folder, in_flight, _lanes: lanes });
    }

    /// Lets Get Info take over `dir` from a running job: stopping then leaves its size alone.
    pub(crate) fn hand_over_all_sizes_job(&mut self, dir: &Path) -> bool {
        self.all_sizes.as_ref().is_some_and(|a| a.in_flight.borrow_mut().remove(dir))
    }

    /// Cancels the jobs; a cancelled folder loses its partial "calculating…" state.
    fn stop_all_sizes(&mut self) {
        let Some(stopped) = self.all_sizes.take() else { return };
        for dir in stopped.in_flight.borrow().iter() {
            if matches!(self.folder_sizes.get(dir), Some(SizeState::Calculating(_))) {
                self.folder_sizes.remove(dir);
            }
        }
    }
}

/// Sizes queued folders one after another until the queue is empty.
fn spawn_lane(queue: Rc<RefCell<VecDeque<PathBuf>>>, in_flight: Rc<RefCell<HashSet<PathBuf>>>, cx: &mut Context<Workspace>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            let Some(dir) = queue.borrow_mut().pop_front() else { return };
            let Ok(job) = this.update(cx, |w, cx| w.size_job(dir.clone(), cx)) else { return };
            // `None`: Get Info or the preview is sizing it already.
            let Some(job) = job else { continue };
            in_flight.borrow_mut().insert(dir.clone());
            job.await;
            in_flight.borrow_mut().remove(&dir);
        }
    })
}
