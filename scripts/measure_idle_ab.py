"""A/B tablet power measurement for the idle-perf-mode feature (IdleWatcher / PerfMode.kt).

Same method as measure_battery_ab.py, but the toggled variable is touch activity, not the OS
battery saver: "active" arms send a tap every 3s (keeps IdleWatcher's 15s timer from firing, so
the panel stays pinned at its fastest mode + sustained-perf); "idle" arms send nothing (the pin
drops after ~15-20s and stays dropped). A-B-A so the thermal ramp over a session doesn't get
credited to whichever arm ran second.

    python scripts/measure_idle_ab.py --arm-minutes 5

Run explicitly PLUGGED per user request. NOTE: `dumpsys battery` on a charging device often
clamps current near 0 because the charger — not the battery — is supplying the load; a real
drain delta is not guaranteed here the way it is on battery power. Reported as-is either way.
"""
import argparse
import re
import statistics
import subprocess
import sys
import time

ANIM = r"G:\projects\Weylus\scripts\perf_animate.html"


def adb(*args, serial=None):
    cmd = ["adb"] + (["-s", serial] if serial else []) + list(args)
    return subprocess.run(cmd, capture_output=True, text=True, timeout=30).stdout


def battery(serial=None):
    out = adb("shell", "dumpsys", "battery", serial=serial)
    def field(name, default=0.0):
        m = re.search(rf"^\s*{re.escape(name)}\s*:\s*(-?\d+)", out, re.M)
        return float(m.group(1)) if m else default
    return {
        "current_ma": field("Battery current"),
        "level": field("level"),
        "temp_c": field("temperature") / 10.0,
        "plugged": "USB powered: true" in out or "AC powered: true" in out,
        "status": int(field("status")),
    }


def sample_arm(label, active, seconds, settle, serial):
    print(f"\n[{label}] {'ACTIVE (tap/3s)' if active else 'IDLE (no input)'} — settling {settle}s", flush=True)
    time.sleep(settle)
    print(f"[{label}] sampling {seconds}s", end="", flush=True)

    samples, temps = [], []
    t_end = time.time() + seconds
    last_tap = 0.0
    while time.time() < t_end:
        if active and time.time() - last_tap >= 3.0:
            adb("shell", "input", "tap", "500", "500", serial=serial)
            last_tap = time.time()
        b = battery(serial)
        samples.append(b["current_ma"])
        temps.append(b["temp_c"])
        print(".", end="", flush=True)
        time.sleep(2)
    print()

    draining = [s for s in samples if s < 0]
    return {
        "label": label,
        "active": active,
        "median_ma": statistics.median(samples) if samples else 0.0,
        "mean_ma": statistics.mean(samples) if samples else 0.0,
        "drain_pct": 100.0 * len(draining) / len(samples) if samples else 0.0,
        "drain_ma": statistics.median(draining) if draining else 0.0,
        "temp_start": temps[0] if temps else 0.0,
        "temp_end": temps[-1] if temps else 0.0,
        "n": len(samples),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--arm-minutes", type=float, default=5.0)
    ap.add_argument("--settle", type=int, default=25)
    ap.add_argument("--arms", default="active,idle,active")
    ap.add_argument("--serial", default=None)
    args = ap.parse_args()

    pre = battery(args.serial)
    print(f"start: level={pre['level']:.0f}% temp={pre['temp_c']:.1f}C "
          f"current={pre['current_ma']:.0f}mA plugged={pre['plugged']} status={pre['status']}")
    if pre["plugged"]:
        print("\n!! PLUGGED IN (run as requested) — the charger may absorb the load and readings "
              "can sit near 0 regardless of arm.\n", file=sys.stderr)

    subprocess.run(["powershell", "-Command", f"Start-Process '{ANIM}'"], capture_output=True)
    time.sleep(3)

    results = []
    for i, arm in enumerate(args.arms.split(",")):
        active = arm.strip().lower() == "active"
        results.append(sample_arm(f"arm{i+1}", active, args.arm_minutes * 60, args.settle, args.serial))

    print("\n" + "=" * 78)
    print(f"{'arm':<6} {'state':<8} {'median mA':>10} {'mean mA':>9} "
          f"{'% draining':>11} {'drain mA':>9} {'temp C':>14}")
    print("-" * 78)
    for r in results:
        print(f"{r['label']:<6} {'active' if r['active'] else 'idle':<8} {r['median_ma']:>10.0f} "
              f"{r['mean_ma']:>9.0f} {r['drain_pct']:>10.0f}% {r['drain_ma']:>9.0f} "
              f"{r['temp_start']:>6.1f}->{r['temp_end']:<7.1f}")
    print("=" * 78)

    act = [r for r in results if r["active"]]
    idl = [r for r in results if not r["active"]]
    if act and idl:
        a = statistics.median([r["mean_ma"] for r in act])
        b = statistics.median([r["mean_ma"] for r in idl])
        print(f"active (pinned fastest): net {a:+.0f} mA")
        print(f"idle   (pin dropped)   : net {b:+.0f} mA")
        print(f"swing at the battery terminal: {b - a:+.0f} mA")
    return 0


if __name__ == "__main__":
    sys.exit(main())
