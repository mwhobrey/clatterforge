// Stands in for a workspace setup step such as `npm ci`: `install` writes a dependency into
// the git-ignored `deps/` directory of the current worktree; `touch_tracked` also rewrites a
// committed file the way `next build` rewrites `next-env.d.ts`; `litter` leaves a file Git
// does not ignore; anything else exits non-zero the way a broken install does.
use std::fs;

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some(mode @ ("install" | "touch_tracked" | "litter")) => {
            fs::create_dir_all("deps").unwrap();
            fs::write("deps/installed.txt", "installed by fake setup").unwrap();
            if mode == "touch_tracked" {
                fs::write("README.md", "rewritten by a build\n").unwrap();
            }
            if mode == "litter" {
                fs::write("stray.log", "left behind").unwrap();
            }
        }
        _ => {
            eprintln!("fake setup: lockfile out of date");
            std::process::exit(3);
        }
    }
}
