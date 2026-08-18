//! Smoke test for the virtual-display cursor barrier (Windows only).
//!
//! Enumerates every monitor and probes the reachable cursor position at each monitor's
//! centre with the barrier off vs. armed. A monitor whose centre becomes unreachable while
//! armed is one the barrier locks the cursor out of (the virtual display); real monitors
//! must stay reachable.
//!
//! Moves the mouse cursor and restores it. Run:
//!   cargo run --release --example cursor_barrier_smoke

#[cfg(target_os = "windows")]
fn main() {
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};
    use std::{thread::sleep, time::Duration};
    use winapi::shared::minwindef::{BOOL, LPARAM, TRUE};
    use winapi::shared::windef::{HDC, HMONITOR, LPRECT, POINT, RECT};
    use winapi::um::winuser::{
        EnumDisplayMonitors, GetCursorPos, GetSystemMetrics, SendInput, SetCursorPos, INPUT,
        INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK,
        SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    };

    unsafe extern "system" fn collect(_h: HMONITOR, _dc: HDC, r: LPRECT, l: LPARAM) -> BOOL {
        (*(l as *mut Vec<RECT>)).push(*r);
        TRUE
    }

    // Move via SendInput (absolute, over the whole virtual desktop) so the move passes through
    // the WH_MOUSE_LL hook the barrier installs — SetCursorPos does not trigger that hook.
    unsafe fn probe(x: i32, y: i32) -> (i32, i32) {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        let nx = ((x - vx) as i64 * 65535 / (vw - 1) as i64) as i32;
        let ny = ((y - vy) as i64 * 65535 / (vh - 1) as i64) as i32;

        let mut inp: INPUT = zeroed();
        inp.type_ = INPUT_MOUSE;
        {
            let mi = inp.u.mi_mut();
            mi.dx = nx;
            mi.dy = ny;
            mi.dwFlags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        }
        SendInput(1, &mut inp, size_of::<INPUT>() as i32);
        sleep(Duration::from_millis(80)); // let the hook process the injected move
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        (p.x, p.y)
    }

    // Reachable = the cursor landed at (near) the requested point (tolerate abs-coord rounding).
    fn reachable(got: (i32, i32), want: (i32, i32)) -> bool {
        (got.0 - want.0).abs() <= 2 && (got.1 - want.1).abs() <= 2
    }

    unsafe {
        let mut rects: Vec<RECT> = Vec::new();
        EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(collect),
            &mut rects as *mut _ as LPARAM,
        );
        let centers: Vec<(i32, i32)> = rects
            .iter()
            .map(|r| ((r.left + r.right) / 2, (r.top + r.bottom) / 2))
            .collect();

        let mut orig = POINT { x: 0, y: 0 };
        GetCursorPos(&mut orig);

        weylus::virtual_display::release_cursor();
        sleep(Duration::from_millis(150));
        let free: Vec<_> = centers.iter().map(|&(x, y)| probe(x, y)).collect();

        weylus::virtual_display::lock_out_cursor();
        sleep(Duration::from_millis(300)); // hook install + arm
        let locked: Vec<_> = centers.iter().map(|&(x, y)| probe(x, y)).collect();

        weylus::virtual_display::release_cursor();
        sleep(Duration::from_millis(150));
        let freed: Vec<_> = centers.iter().map(|&(x, y)| probe(x, y)).collect();

        SetCursorPos(orig.x, orig.y); // restore

        println!("monitor rect                    center        free->     locked->   freed->    locked-out?");
        let mut locked_out = 0;
        let mut stayed = 0;
        let mut restore_ok = true;
        for i in 0..centers.len() {
            let r = rects[i];
            // Reachable when free but not when locked = the barrier locked this monitor out.
            let out = reachable(free[i], centers[i]) && !reachable(locked[i], centers[i]);
            if out {
                locked_out += 1;
            } else if reachable(free[i], centers[i]) {
                stayed += 1;
            }
            if !reachable(freed[i], centers[i]) && reachable(free[i], centers[i]) {
                restore_ok = false;
            }
            println!(
                "({:>6},{:>5})-({:>6},{:>5})  {:>12?}  {:>10?}  {:>10?}  {:>10?}   {}",
                r.left,
                r.top,
                r.right,
                r.bottom,
                centers[i],
                free[i],
                locked[i],
                freed[i],
                if out { "YES" } else { "no" }
            );
        }
        println!();
        println!(
            "{}",
            if locked_out >= 1 && stayed >= 1 {
                "PASS: barrier locked the cursor out of the virtual display while keeping real \
                 monitors reachable."
            } else if locked_out == 0 {
                "INCONCLUSIVE: no monitor was locked out — is the MTT virtual display attached?"
            } else {
                "WARN: every monitor got locked out — real monitors should stay reachable."
            }
        );
        println!(
            "{}",
            if restore_ok {
                "PASS: cursor reach fully restored after release."
            } else {
                "WARN: reach differed after release (unexpected)."
            }
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn main() {
    eprintln!("cursor_barrier_smoke is Windows-only.");
}
