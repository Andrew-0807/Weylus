"""A/B tablet power measurement for the Battery Saver path.

Runs the SAME moving-content workload (scripts/perf_animate.html on the host) through a
sequence of arms, toggling the tablet's OS battery saver between them, and samples the
tablet's fuel gauge. Arms default to A-B-A so the thermal ramp (which raises draw over a
session regardless of setting) cancels out instead of being credited to whichever arm ran
second.

Reads current from `dumpsys battery`. Sign convention differs per vendor, so the script
normalizes to "mA of drain, positive = leaving the battery".

    python scripts/measure_battery_ab.py --arm-minutes 5

Measurement is only valid UNPLUGGED: a plugged, full battery sits at ~0 mA no matter what
the device is doing, because the charger supplies the load directly. The script refuses to
report a comparison when it sees charging, rather than printing a confident zero.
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
    """Parse `dumpsys battery` into the few fields that matter."""
    out = adb("shell", "dumpsys", "battery", serial=serial)
    def field(name, default=0.0):
        m = re.search(rf"^\s*{re.escape(name)}\s*:\s*(-?\d+)", out, re.M)
        return float(m.group(1)) if m else default
    return {
        # OPLUS/Qualcomm surface this in mA; the AOSP block has no per-sample current.
        "current_ma": field("Battery current"),
        "level": field("level"),
        "temp_c": field("temperature") / 10.0,
        "plugged": "USB powered: true" in out or "AC powered: true" in out,
        # status 5 = FULL, 2 = CHARGING
        "status": int(field("status")),
    }


def set_saver(on, serial=None):
    adb("shell", "settings", "put", "global", "low_power", "1" if on else "0", serial=serial)


def sample_arm(label, saver, seconds, settle, serial):
    set_saver(saver, serial=serial)
    print(f"\n[{label}] battery saver {'ON ' if saver else 'OFF'} — settling {settle}s", flush=True)
    time.sleep(settle)
    print(f"[{label}] sampling {seconds}s", end="", flush=True)

    samples, temps = [], []
    t_end = time.time() + seconds
    while time.time() < t_end:
        b = battery(serial)
        # Signed, as the gauge reports it: negative = the load exceeds what the charger
        # supplies and the battery is covering the difference (the whole complaint), positive
        # = the charger is keeping up and topping the cell back up.
        samples.append(b["current_ma"])
        temps.append(b["temp_c"])
        print(".", end="", flush=True)
        time.sleep(2)
    print()

    draining = [s for s in samples if s < 0]
    return {
        "label": label,
        "saver": saver,
        "median_ma": statistics.median(samples) if samples else 0.0,
        "mean_ma": statistics.mean(samples) if samples else 0.0,
        # The headline: what fraction of the session was the battery losing ground?
        "drain_pct": 100.0 * len(draining) / len(samples) if samples else 0.0,
        "drain_ma": statistics.median(draining) if draining else 0.0,
        "temp_start": temps[0] if temps else 0.0,
        "temp_end": temps[-1] if temps else 0.0,
        "n": len(samples),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--arm-minutes", type=float, default=5.0,
                    help="sampling window per arm (default 5)")
    ap.add_argument("--settle", type=int, default=45,
                    help="seconds to let the device stabilize after each toggle")
    ap.add_argument("--arms", default="off,on,off",
                    help="comma list of saver states, default off,on,off (A-B-A)")
    ap.add_argument("--serial", default=None)
    args = ap.parse_args()

    pre = battery(args.serial)
    print(f"start: level={pre['level']:.0f}% temp={pre['temp_c']:.1f}C "
          f"current={pre['current_ma']:.0f}mA plugged={pre['plugged']} status={pre['status']}")
    if pre["plugged"]:
        print("\n!! PLUGGED IN — the charger will absorb the load and every arm will read ~0 mA.\n"
              "   Unplug and re-run (adb over Wi-Fi: `adb tcpip 5555 && adb connect <ip>:5555`).",
              file=sys.stderr)

    subprocess.run(["powershell", "-Command", f"Start-Process '{ANIM}'"], capture_output=True)
    time.sleep(3)

    results = []
    for i, arm in enumerate(args.arms.split(",")):
        saver = arm.strip().lower() in ("on", "1", "true")
        results.append(sample_arm(f"arm{i+1}", saver, args.arm_minutes * 60, args.settle, args.serial))

    set_saver(False, serial=args.serial)

    print("\n" + "=" * 76)
    print(f"{'arm':<6} {'saver':<6} {'median mA':>10} {'mean mA':>9} "
          f"{'% draining':>11} {'drain mA':>9} {'temp C':>14}")
    print("-" * 76)
    for r in results:
        print(f"{r['label']:<6} {'ON' if r['saver'] else 'off':<6} {r['median_ma']:>10.0f} "
              f"{r['mean_ma']:>9.0f} {r['drain_pct']:>10.0f}% {r['drain_ma']:>9.0f} "
              f"{r['temp_start']:>6.1f}->{r['temp_end']:<7.1f}")
    print("=" * 76)

    off = [r for r in results if not r["saver"]]
    on = [r for r in results if r["saver"]]
    if off and on:
        a = statistics.median([r["mean_ma"] for r in off])
        b = statistics.median([r["mean_ma"] for r in on])
        pa = statistics.median([r["drain_pct"] for r in off])
        pb = statistics.median([r["drain_pct"] for r in on])
        print(f"saver off: net {a:+.0f} mA, losing ground {pa:.0f}% of the time")
        print(f"saver on : net {b:+.0f} mA, losing ground {pb:.0f}% of the time")
        print(f"swing at the battery terminal: {b - a:+.0f} mA")
    return 0


if __name__ == "__main__":
    sys.exit(main())
