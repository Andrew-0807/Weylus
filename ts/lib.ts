interface Window {
    ManagedMediaSource: any;
}

enum LogLevel {
    ERROR = 0,
    WARN,
    INFO,
    DEBUG,
    TRACE,
}

let log_pre: HTMLPreElement;
let log_level: LogLevel = LogLevel.ERROR;
let no_log_messages: boolean = true;

let fps_out: HTMLOutputElement;
let frame_count = 0;
let last_fps_calc: number = performance.now();

let check_video: HTMLInputElement;

// True when the requested frame rate should auto-track the panel refresh (no saved/pinned value).
let fps_is_auto = false;

// Measure the display refresh by timing rAF callbacks. WebViews throttle rAF to the panel's
// refresh, so this ≈ the device's Hz (the native shell drives the panel to its max mode).
function detect_refresh_hz(cb: (hz: number) => void) {
    let frames = 0;
    let start = 0;
    const sample = (t: number) => {
        if (start === 0) start = t;
        frames++;
        if (frames < 12) { requestAnimationFrame(sample); return; }
        let hz = Math.round(1000 * (frames - 1) / (t - start));
        cb(hz > 0 ? hz : 60);
    };
    requestAnimationFrame(sample);
}

function run(level: string) {
    window.onload = () => {
        log_pre = document.getElementById("log") as HTMLPreElement;
        log_pre.textContent = "";
        log_level = LogLevel[level];
        fps_out = document.getElementById("fps") as HTMLOutputElement;
        check_video = document.getElementById("enable_video") as HTMLInputElement;
        window.addEventListener("error", (e: ErrorEvent | Event | UIEvent) => {
            if ((e as ErrorEvent).error) {
                let err = e as ErrorEvent;
                log(LogLevel.ERROR, err.filename + ":L" + err.lineno + ":" + err.colno + ": " + err.message + " Error object: " + JSON.stringify(err.error));
            } else if ((e as Event | UIEvent).target) {
                let ev = e as Event;
                let src = (e.target as any).src;
                if (ev.target instanceof HTMLVideoElement)
                    log(LogLevel.ERROR, "Failed to decode video, try reducing resolution or disabling hardware acceleration and reload the page. Error src: " + src);
                else
                    log(LogLevel.ERROR, "Failed to obtain resource, target: " + ev.target + " type: " + ev.type + " src: " + src + " Error object: " + JSON.stringify(ev));
            } else {
                log(LogLevel.WARN, "Got unknown event: " + JSON.stringify(e));
            }
            return false;
        }, true)
        init();
    };
}

function log(level: LogLevel, msg: string) {
    if (level > log_level)
        return;

    if (level == LogLevel.TRACE)
        console.trace(msg);
    else if (level == LogLevel.DEBUG)
        console.debug(msg);
    else if (level == LogLevel.INFO)
        console.info(msg);
    else if (level == LogLevel.WARN)
        console.warn(msg);
    else if (level == LogLevel.ERROR)
        console.error(msg);

    if (no_log_messages) {
        no_log_messages = false;
        document.getElementById("log_section").classList.remove("hide");
    }
    log_pre.textContent += LogLevel[level] + ": " + msg + "\n";
}

function frame_rate_scale(x: number) {
    return Math.pow(x / 100, 1.5);
}

function frame_rate_scale_inv(x: number) {
    return 100 * Math.pow(x, 2 / 3);
}


// Desktop readability on small panels. The virtual display used to be set to the client's raw
// pixel count, so a 5" phone got a 1080p Windows desktop at ~500 px/inch: sharp and unreadable.
// A CSS px is ~1/160 inch on Android (it *is* a dp), so innerWidth/160 is the panel's physical
// width, and the mode is picked from physical size instead of pixel count — same apparent text
// size on a 5" phone and an 11" tablet, with no per-device configuration.
// 320 px/inch is calibrated on the 11" 3.2K tablet running native (3200 px over ~10 in wide),
// the mode already signed off on, so tablets keep the behaviour they have today.
const UI_PX_PER_INCH = 320;
// Below this Windows dialogs stop fitting, so a tiny panel gets a zoomable 1280-wide desktop
// rather than an unusably cramped one.
const MIN_DESKTOP_WIDTH = 1280;

// Clamp a requested virtual-display mode to a physically readable size, keeping aspect.
// `ui_scale` is the user's "Desktop Size" multiplier (1 = auto, 2 = twice as large UI);
// 0 disables the clamp (raw panel pixels).
function readable_mode(w: number, h: number, ui_scale: number): [number, number] {
    if (!(ui_scale > 0) || w < 2 || h < 2)
        return [w, h];
    let inches = window.innerWidth / 160;
    let target = Math.min(w, Math.max(MIN_DESKTOP_WIDTH, Math.round(inches * UI_PX_PER_INCH / ui_scale)));
    return [target, Math.round(h * target / w)];
}

function calc_max_video_resolution(scale: number) {
    return [
        Math.round(scale * window.innerWidth * window.devicePixelRatio),
        Math.round(scale * window.innerHeight * window.devicePixelRatio)
    ];
}

function fresh_canvas() {
    let canvas_old = document.getElementById("canvas");
    let canvas = document.createElement("canvas");
    canvas.id = canvas_old.id;
    canvas_old.classList.forEach((cls) => canvas.classList.add(cls));
    canvas_old.replaceWith(canvas);
    return canvas;
}

class Rect {
    x: number;
    y: number;
    w: number;
    h: number;
}

class CustomInputAreas {
    mouse: Rect;
    touch: Rect;
    pen: Rect;
}

class Settings {
    webSocket: WebSocket;
    checks: Map<string, HTMLInputElement>;
    capturable_select: HTMLSelectElement;
    frame_rate_input: HTMLInputElement;
    frame_rate_output: HTMLOutputElement;
    scale_video_input: HTMLInputElement;
    scale_video_output: HTMLOutputElement;
    range_min_pressure: HTMLInputElement;
    client_name_input: HTMLInputElement;
    debug_position_select: HTMLSelectElement;
    ui_size_select: HTMLSelectElement;
    standby_timer_select: HTMLSelectElement;
    standby_style_select: HTMLSelectElement;
    check_aggressive_seek: HTMLInputElement;
    custom_input_areas: CustomInputAreas;
    settings: HTMLElement;

    constructor(webSocket: WebSocket) {
        this.webSocket = webSocket;
        this.checks = new Map<string, HTMLInputElement>();
        this.capturable_select = document.getElementById("window") as HTMLSelectElement;
        this.frame_rate_input = document.getElementById("frame_rate") as HTMLInputElement;
        this.frame_rate_input.min = frame_rate_scale_inv(0).toString();
        this.frame_rate_input.max = frame_rate_scale_inv(144).toString();
        this.frame_rate_output = this.frame_rate_input.nextElementSibling as HTMLOutputElement;
        this.scale_video_input = document.getElementById("scale_video") as HTMLInputElement;
        this.scale_video_output = this.scale_video_input.nextElementSibling as HTMLOutputElement;
        this.range_min_pressure = document.getElementById("min_pressure") as HTMLInputElement;
        this.client_name_input = document.getElementById("client_name") as HTMLInputElement;
        this.debug_position_select = document.getElementById("debug_position") as HTMLSelectElement;
        this.ui_size_select = document.getElementById("ui_size") as HTMLSelectElement;
        this.standby_timer_select = document.getElementById("standby_timer") as HTMLSelectElement;
        this.standby_style_select = document.getElementById("standby_style") as HTMLSelectElement;
        this.frame_rate_input.oninput = () => {
            this.frame_rate_output.value = Math.round(frame_rate_scale(this.frame_rate_input.valueAsNumber)).toString();
        }
        this.scale_video_input.oninput = () => {
            let [w, h] = calc_max_video_resolution(this.scale_video_input.valueAsNumber)
            this.scale_video_output.value = w + "x" + h
        }

        // Settings UI
        this.settings = document.getElementById("settings");
        this.settings.onclick = (e) => e.stopPropagation();
        let handle = document.getElementById("handle");

        // Settings elements
        this.settings.querySelectorAll("input[type=checkbox]").forEach(
            (elem, _key, _parent) => this.checks.set(elem.id, elem as HTMLInputElement)
        );

        this.load_settings();

        // ?fps=N (BUILD-SPEC perf harness): pin the requested frame rate, overriding the
        // saved/default slider so measure→tune runs are deterministic. Reuses the URL-param
        // pattern (?role/?link/?perf). ponytail: test/tuning knob, not a persisted setting.
        let params = new URLSearchParams(window.location.search);
        let fps_param = params.get("fps");
        if (fps_param) {
            let fps = Number(fps_param);
            if (fps > 0) {
                this.frame_rate_input.value = frame_rate_scale_inv(fps).toString();
                this.frame_rate_output.value = Math.round(fps).toString();
            }
        }

        // PC-managed session: the desktop passes the Profile's absolute video (?w/?h) and input
        // (?input). Apply them over the client's own controls and hide the redundant ones.
        let mw = Number(params.get("w"));
        let mh = Number(params.get("h"));
        if (mw > 0 && mh > 0) {
            pc_managed = true;
            forced_w = mw;
            forced_h = mh;
            this.scale_video_output.value = forced_w + "x" + forced_h;
            // The PC owns quality — hold steady, adaptive off (same as the USB link, D5).
            usb_link = true;
            // Map the Profile's input axis onto the three pointer checkboxes.
            let inp = params.get("input");
            let mouse = this.checks.get("enable_mouse");
            let stylus = this.checks.get("enable_stylus");
            let touch = this.checks.get("enable_touch");
            if (inp === "none") { mouse.checked = stylus.checked = touch.checked = false; }
            else if (inp === "pointer") { mouse.checked = touch.checked = true; stylus.checked = false; }
            else if (inp === "stylus") { mouse.checked = touch.checked = stylus.checked = true; }
            // Hide every control the PC now owns (source, resolution, fps, input, adaptive).
            this.settings.querySelectorAll(".server-owned").forEach((el) => el.classList.add("hide"));
        }

        // Auto frame rate: track the panel's measured refresh (capped) unless the user pinned a
        // value (saved slider or ?fps=). Adaptive Quality then trades resolution, not FPS, to hold it.
        if (fps_is_auto && !fps_param) {
            detect_refresh_hz((hz) => {
                let target = Math.min(hz, 120);
                this.frame_rate_input.value = frame_rate_scale_inv(target).toString();
                this.frame_rate_output.value = Math.round(target).toString();
                this.send_server_config();
            });
        }

        // event handling

        // client only
        handle.onclick = () => { this.toggle() };
        handle.onkeydown = (e: KeyboardEvent) => {
            if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                this.toggle();
            }
        };
        this.checks.get("lefty").onchange = (e) => {
            let is_lefty = (e.target as HTMLInputElement).checked;
            this.apply_lefty(is_lefty);
            this.save_settings();
        };

        document.getElementById("vanish").onclick = () => {
            this.hide();
        }

        this.checks.get("stretch").onchange = () => {
            stretch_video();
            this.save_settings();
        };

        this.checks.get("enable_debug_overlay").onchange = (e) => {
            let enabled = (e.target as HTMLInputElement).checked;
            set_debug_overlay_enabled(enabled);
            this.save_settings();
        };

        if (this.debug_position_select) {
            this.debug_position_select.onchange = () => {
                let pos = this.debug_position_select.value;
                apply_debug_overlay_position(pos);
                this.save_settings();
            };
        }

        const sub_debug_keys = [
            "debug_show_fps",
            "debug_show_latency",
            "debug_show_video",
            "debug_show_host",
            "debug_show_pointer",
            "debug_show_raw_events"
        ];
        for (const k of sub_debug_keys) {
            const chk = this.checks.get(k);
            if (chk) {
                chk.onchange = () => {
                    this.save_settings();
                    update_debug_overlay();
                };
            }
        }

        this.check_aggressive_seek = this.checks.get("aggressive_seeking");
        this.check_aggressive_seek.onchange = () => {
            this.save_settings();
        };

        this.checks.get("enable_video").onchange = (e) => {
            let enabled = (e.target as HTMLInputElement).checked;
            document.getElementById("video").classList.toggle("vanish", !enabled);
            document.getElementById("canvas").classList.toggle("vanish", enabled);
            this.save_settings();
            if (enabled) {
                this.webSocket.send('"ResumeVideo"');
            } else {
                this.webSocket.send('"PauseVideo"');
            }
        }

        let upd_pointer = () => {
            this.save_settings();
            // Never (re)attach input listeners for a passive display.
            if (!is_passive_display())
                new PointerHandler(this.webSocket);
        }
        this.checks.get("enable_mouse").onchange = upd_pointer;
        this.checks.get("enable_stylus").onchange = upd_pointer;
        this.checks.get("enable_touch").onchange = upd_pointer;

        this.checks.get("energysaving").onchange = (e) => {
            this.save_settings();
            this.toggle_energysaving((e.target as HTMLInputElement).checked);
        };

        let standby_follow_chk = this.checks.get("standby_follow_pc");
        if (standby_follow_chk) {
            standby_follow_chk.onchange = () => {
                this.sync_standby_controls();
                this.save_settings();
                if (standby_follow_chk.checked) {
                    set_standby_active(host_in_standby);
                } else {
                    set_standby_active(false);
                    reset_standby_timer();
                }
            };
        }
        if (this.standby_timer_select) {
            this.standby_timer_select.onchange = () => {
                this.save_settings();
                reset_standby_timer();
            };
        }
        if (this.standby_style_select) {
            this.standby_style_select.onchange = () => {
                this.save_settings();
                apply_standby_style(this.standby_style_select.value);
            };
        }
        this.sync_standby_controls();
        apply_standby_style(this.standby_style_select ? this.standby_style_select.value : "black");

        this.checks.get("battery_saver").onchange = () => {
            this.save_settings();
            this.send_server_config();
        };

        // Hook for the Android shell (PerfMode.kt): the OS battery saver drives the same toggle,
        // so the user flips one system switch instead of digging into this panel. No-op in a
        // plain browser — nothing calls it there.
        (window as any).weylus_set_battery_saver = (on: boolean) => {
            let chk = this.checks.get("battery_saver");
            if (!chk || chk.checked === on) return;
            chk.checked = on;
            this.save_settings();
            this.send_server_config();
        };

        this.checks.get("enable_custom_input_areas").onchange = () => {
            this.save_settings();
        };

        this.checks.get("adaptive_quality").onchange = (e) => {
            this.save_settings();
            // Turning adaptivity off should immediately restore the user's chosen quality.
            if (!(e.target as HTMLInputElement).checked)
                adaptive_factor = 1.0;
            adaptive_good_streak = 0;
            this.send_server_config();
            update_link_quality();
        };

        this.frame_rate_input.onchange = () => this.save_settings();
        this.range_min_pressure.onchange = () => this.save_settings();

        // server
        let upd_server_config = () => { this.save_settings(); this.send_server_config() };
        this.checks.get("capture_cursor").onchange = upd_server_config;
        this.checks.get("force_169").onchange = upd_server_config;
        let restore_chk = this.checks.get("restore_cursor");
        if (restore_chk)
            restore_chk.onchange = upd_server_config;
        this.scale_video_input.onchange = upd_server_config;
        if (this.ui_size_select)
            this.ui_size_select.onchange = upd_server_config;
        this.client_name_input.onchange = upd_server_config;
        this.frame_rate_input.onchange = upd_server_config;

        document.getElementById("custom_input_areas").onclick = () => {
            this.webSocket.send('"ChooseCustomInputAreas"');
        };
        this.capturable_select.onchange = () => this.send_server_config();
    }

    // "Desktop Size": 1 = auto (readable default), 1.5/2 = progressively larger Windows UI,
    // 0 = raw panel pixels (no clamp).
    ui_scale(): number {
        let v = this.ui_size_select ? Number(this.ui_size_select.value) : 1;
        return isNaN(v) ? 1 : v;
    }

    adaptive_enabled(): boolean {
        // Adaptive quality is pinned OFF on the USB link (BUILD-SPEC D5): the link
        // is fat and reliable, so hold steady high quality instead of dipping.
        if (usb_link)
            return false;
        let c = this.checks.get("adaptive_quality");
        return c ? c.checked : false;
    }

    send_server_config() {
        let config = new Object(null);
        config["capturable_id"] = Number(this.capturable_select.value);
        config["capture_cursor"] = this.checks.get("capture_cursor").checked;
        let restore_chk = this.checks.get("restore_cursor");
        config["restore_cursor"] = restore_chk ? restore_chk.checked : true;
        let [w, h] = calc_max_video_resolution(this.scale_video_input.valueAsNumber);
        // Force 16:9: narrow the wider-than-16:9 dimension so the desktop stays a standard aspect
        // (e.g. native 3200×1440 → 2560×1440) instead of the tablet's ultrawide panel ratio.
        if (this.checks.get("force_169")?.checked) {
            if (w * 9 > h * 16) w = Math.round(h * 16 / 9);
            else h = Math.round(w * 9 / 16);
        }
        // PC-managed: the desktop Profile's absolute resolution wins over the local scale slider.
        if (pc_managed) { w = forced_w; h = forced_h; }
        // Battery Saver: quarter the pixels and cap the encode rate. Overrides the PC-managed
        // resolution too — the device, not the host, knows it is thermally/power limited.
        let battery_saver = this.checks.get("battery_saver")?.checked ?? false;
        if (battery_saver) {
            w = Math.max(2, Math.round(w / 2));
            h = Math.max(2, Math.round(h / 2));
        }
        // Native mode for the virtual display (P2): the requested resolution BEFORE adaptive
        // shrink, so the Windows monitor stays at native even while "budget" mode trims the encode.
        // Clamped to a physically readable size unless the PC drives the session (?w/?h is an
        // explicit operator choice, and the knob to test a specific mode by hand).
        let [native_w, native_h] = readable_mode(w, h, pc_managed ? 0 : this.ui_scale());
        // Adaptive quality: shrink the requested resolution when the link can't keep up.
        // adaptive_factor is driven by evaluate_adaptive() from measured buffer lag / fps.
        if (this.adaptive_enabled() && adaptive_factor < 1) {
            w = Math.max(2, Math.round(w * adaptive_factor));
            h = Math.max(2, Math.round(h * adaptive_factor));
        }
        w = w - (w % 2);
        h = h - (h % 2);
        native_w = native_w - (native_w % 2);
        native_h = native_h - (native_h % 2);
        config["max_width"] = w;
        config["max_height"] = h;
        config["native_width"] = native_w;
        config["native_height"] = native_h;
        config["native_refresh"] = Math.max(1, Math.round(frame_rate_scale(this.frame_rate_input.valueAsNumber)));
        let frame_rate = frame_rate_scale(this.frame_rate_input.valueAsNumber);
        if (battery_saver) frame_rate = Math.min(frame_rate, 30);
        config["frame_rate"] = frame_rate;
        if (this.client_name_input.value)
            config["client_name"] = this.client_name_input.value;
        if (usb_link)
            config["usb_link"] = true;
        // Keep the displayed resolution truthful about what is actually being requested.
        this.scale_video_output.value = w + "x" + h;
        if (this.webSocket && this.webSocket.readyState === WebSocket.OPEN)
            this.webSocket.send(JSON.stringify({ "Config": config }));
    }

    save_settings() {
        let settings = Object(null);
        for (const [key, elem] of this.checks.entries())
            settings[key] = elem.checked;
        settings["frame_rate"] = frame_rate_scale(this.frame_rate_input.valueAsNumber).toString();
        settings["scale_video"] = this.scale_video_input.value;
        settings["min_pressure"] = this.range_min_pressure.value;
        settings["custom_input_areas"] = this.custom_input_areas;
        settings["client_name"] = this.client_name_input.value;
        if (this.ui_size_select)
            settings["ui_size"] = this.ui_size_select.value;
        if (this.standby_timer_select)
            settings["standby_timer"] = this.standby_timer_select.value;
        if (this.standby_style_select)
            settings["standby_style"] = this.standby_style_select.value;
        if (this.debug_position_select)
            settings["debug_position"] = this.debug_position_select.value;
        localStorage.setItem("settings", JSON.stringify(settings));
    }

    load_settings() {
        let settings_string = localStorage.getItem("settings");
        let default_fps = (usb_link || session_role === "display") ? 90 : 60;
        if (settings_string === null) {
            fps_is_auto = true;
            this.frame_rate_input.value = frame_rate_scale_inv(default_fps).toString();
            this.frame_rate_output.value = (default_fps).toString();
            let [w, h] = calc_max_video_resolution(this.scale_video_input.valueAsNumber)
            this.scale_video_output.value = w + "x" + h;
            if (this.debug_position_select)
                this.debug_position_select.value = "top-right";
            apply_debug_overlay_position("top-right");
            set_debug_overlay_enabled(false);
            return;
        }
        try {
            let settings = JSON.parse(settings_string);
            for (const [key, elem] of this.checks.entries()) {
                if (typeof settings[key] === "boolean")
                    elem.checked = settings[key];
            }
            let upd_limit = settings["frame_rate"];
            fps_is_auto = !upd_limit;
            if (upd_limit)
                this.frame_rate_input.value = frame_rate_scale_inv(upd_limit).toString();
            else
                this.frame_rate_input.value = frame_rate_scale_inv(default_fps).toString();
            this.frame_rate_output.value = Math.round(frame_rate_scale(this.frame_rate_input.valueAsNumber)).toString();

            let scale_video = settings["scale_video"];
            if (scale_video)
                this.scale_video_input.value = scale_video;
            let [w, h] = calc_max_video_resolution(this.scale_video_input.valueAsNumber);
            this.scale_video_output.value = w + "x" + h;

            let min_pressure = settings["min_pressure"];
            if (min_pressure)
                this.range_min_pressure.value = min_pressure;

            this.custom_input_areas = settings["custom_input_areas"];

            this.apply_lefty(this.checks.get("lefty").checked);

            if (!this.checks.get("enable_video").checked || this.checks.get("energysaving").checked) {
                this.checks.get("enable_video").checked = false;
                if (this.checks.get("energysaving").checked)
                    this.checks.get("enable_video").disabled = true;
                document.getElementById("video").classList.add("vanish");
                document.getElementById("canvas").classList.remove("vanish");
            }

            if (this.checks.get("energysaving").checked) {
                this.toggle_energysaving(true);
            }

            if (this.ui_size_select && settings["ui_size"])
                this.ui_size_select.value = settings["ui_size"];
            if (this.standby_timer_select && settings["standby_timer"] !== undefined)
                this.standby_timer_select.value = settings["standby_timer"];
            if (this.standby_style_select && settings["standby_style"])
                this.standby_style_select.value = settings["standby_style"];

            let debug_pos = settings["debug_position"] || "top-right";
            if (this.debug_position_select)
                this.debug_position_select.value = debug_pos;
            apply_debug_overlay_position(debug_pos);

            if (settings["debug_show_fps"] === undefined && this.checks.get("debug_show_fps"))
                this.checks.get("debug_show_fps").checked = true;
            if (settings["debug_show_latency"] === undefined && this.checks.get("debug_show_latency"))
                this.checks.get("debug_show_latency").checked = true;
            if (settings["debug_show_video"] === undefined && this.checks.get("debug_show_video"))
                this.checks.get("debug_show_video").checked = true;
            if (settings["debug_show_host"] === undefined && this.checks.get("debug_show_host"))
                this.checks.get("debug_show_host").checked = true;
            if (settings["debug_show_pointer"] === undefined && this.checks.get("debug_show_pointer"))
                this.checks.get("debug_show_pointer").checked = true;
            if (settings["debug_show_raw_events"] === undefined && this.checks.get("debug_show_raw_events"))
                this.checks.get("debug_show_raw_events").checked = false;

            let dbg_enabled = this.checks.get("enable_debug_overlay") ? this.checks.get("enable_debug_overlay").checked : false;
            set_debug_overlay_enabled(dbg_enabled);

            if (document.getElementById("custom_input_areas").classList.contains("hide")) {
                this.checks.get("enable_custom_input_areas").checked = false;
            }

            let client_name = settings["client_name"];
            if (client_name)
                this.client_name_input.value = client_name;

        } catch {
            log(LogLevel.DEBUG, "Failed to load settings.")
            return;
        }
    }

    sync_standby_controls() {
        let follow = this.checks.get("standby_follow_pc")?.checked ?? false;
        if (this.standby_timer_select)
            this.standby_timer_select.disabled = follow;
    }

    stretched_video() {
        return this.checks.get("stretch").checked
    }

    pointer_types() {
        let ptrs = [];
        if (this.checks.get("enable_mouse").checked)
            ptrs.push("mouse");
        if (this.checks.get("enable_stylus").checked)
            ptrs.push("pen");
        if (this.checks.get("enable_touch").checked)
            ptrs.push("touch");
        return ptrs;
    }

    get visible(): boolean {
        return !this.settings.classList.contains("hide") && !this.settings.classList.contains("vanish");
    }

    show() {
        this.settings.classList.remove("hide", "vanish");
    }

    hide() {
        this.settings.classList.add("hide");
    }

    apply_lefty(is_lefty: boolean) {
        if (is_lefty) {
            this.settings.classList.add("lefty");
            document.body.classList.add("lefty");
            let handle = document.getElementById("handle");
            if (handle) handle.classList.add("lefty");
        } else {
            this.settings.classList.remove("lefty");
            document.body.classList.remove("lefty");
            let handle = document.getElementById("handle");
            if (handle) handle.classList.remove("lefty");
        }
    }

    toggle() {
        if (this.visible) {
            this.hide();
        } else {
            this.show();
        }
    }

    onCapturableList(window_names: string[]) {
        let current_selection = undefined;
        if (this.capturable_select.selectedOptions[0])
            current_selection = this.capturable_select.selectedOptions[0].textContent;
        let new_index: number;
        this.capturable_select.innerText = "";
        window_names.forEach((name, i) => {
            let option = document.createElement("option");
            option.value = String(i);
            option.innerText = name;
            this.capturable_select.appendChild(option);
            if (name === current_selection)
                new_index = i;
        });
        if (new_index !== undefined) {
            this.capturable_select.value = String(new_index);
        } else if (!current_selection) {
            // First time connecting / no prior selection:
            // If there is a virtual display in the list, auto-select it!
            let virt_idx = window_names.findIndex(n => n.toLowerCase().includes("virtual"));
            if (virt_idx >= 0) {
                this.capturable_select.value = String(virt_idx);
                this.send_server_config();
            } else if (window_names.length > 0) {
                this.capturable_select.value = "0";
            }
        } else {
            // Can't find the window, so don't select anything
            this.capturable_select.value = "";
        }

        // ?capturable=… forces a specific monitor (e.g. the virtual second display). Applied
        // after (re)populating so it wins over the remembered selection and survives refreshes.
        if (forced_capturable) {
            let idx = match_capturable(forced_capturable, window_names);
            if (idx !== null) {
                this.capturable_select.value = String(idx);
                this.send_server_config();
            }
        }
    }

    toggle_energysaving(energysaving: boolean) {
        let canvas = fresh_canvas();
        if (energysaving) {
            let ctx = canvas.getContext("2d");
            ctx.fillStyle = "#000";
            ctx.fillRect(0, 0, canvas.width, canvas.height);
        }

        if (energysaving) {
            this.checks.get("enable_video").checked = false;
            this.checks.get("enable_video").disabled = true;
            this.checks.get("enable_video").dispatchEvent(new Event("change"));
        } else
            this.checks.get("enable_video").disabled = false;
        // A passive display never captures input, so never (re)attach the handler.
        if (settings && !is_passive_display())
            new PointerHandler(this.webSocket);
    }

    video_enabled(): boolean {
        return this.checks.get("enable_video").checked;
    }
}

let settings: Settings;
let debug_overlay: HTMLElement;
let last_pointer_data: Object;
let debug_overlay_timer: number | null = null;
let last_pointer_event: {
    type: string;
    pointerType: string;
    clientX: number;
    clientY: number;
    pressure: number;
    tiltX: number;
    tiltY: number;
    buttons: number;
    time: number;
} | null = null;
let last_perf_metrics: {
    presented_fps: number;
    p99_frame_ms: number;
    dropped_ratio: number;
    mse_buffer_s: number;
} | null = null;

function apply_debug_overlay_position(pos: string) {
    if (!debug_overlay) return;
    const positions = ["top-right", "top-left", "bottom-right", "bottom-left", "center"];
    positions.forEach(p => debug_overlay.classList.remove(`debug-pos-${p}`));
    debug_overlay.classList.add(`debug-pos-${pos}`);
}

function update_debug_overlay() {
    if (!debug_overlay || !settings || !settings.checks.get("enable_debug_overlay")?.checked) {
        return;
    }

    const show_fps = settings.checks.get("debug_show_fps")?.checked ?? true;
    const show_lat = settings.checks.get("debug_show_latency")?.checked ?? true;
    const show_vid = settings.checks.get("debug_show_video")?.checked ?? true;
    const show_host = settings.checks.get("debug_show_host")?.checked ?? true;
    const show_ptr = settings.checks.get("debug_show_pointer")?.checked ?? true;
    const show_raw = settings.checks.get("debug_show_raw_events")?.checked ?? false;

    const fps_row = document.getElementById("debug_hud_fps_row");
    const lat_row = document.getElementById("debug_hud_lat_row");
    const vid_row = document.getElementById("debug_hud_vid_row");
    const host_row = document.getElementById("debug_hud_host_row");
    const ptr_row = document.getElementById("debug_hud_ptr_row");
    const raw_box = document.getElementById("debug_hud_raw_box");

    if (fps_row) fps_row.classList.toggle("hide", !show_fps);
    if (lat_row) lat_row.classList.toggle("hide", !show_lat);
    if (vid_row) vid_row.classList.toggle("hide", !show_vid);
    if (host_row) host_row.classList.toggle("hide", !show_host || !perf_last_host);
    if (ptr_row) ptr_row.classList.toggle("hide", !show_ptr);
    if (raw_box) raw_box.classList.toggle("hide", !show_raw);

    // 1. FPS
    if (show_fps) {
        const fps_val = document.getElementById("debug_hud_fps_val");
        if (fps_val) {
            let recv = fps_out && fps_out.value ? fps_out.value : "0";
            let extra = "";
            if (last_perf_metrics && last_perf_metrics.presented_fps > 0) {
                extra = ` (${last_perf_metrics.presented_fps} pres)`;
            }
            fps_val.textContent = `${recv} fps${extra}`;
        }
    }

    // 2. Latency & Link
    if (show_lat) {
        const lat_val = document.getElementById("debug_hud_lat_val");
        if (lat_val) {
            let state = "offline";
            let state_text = "OFFLINE";
            let rtt_text = "—";
            if (is_connected) {
                if (rtt_ms === null) {
                    state = "fair";
                    state_text = "MEASURING";
                } else {
                    rtt_text = `${Math.round(rtt_ms)} ms`;
                    if (rtt_ms < 60) { state = "good"; state_text = "GOOD"; }
                    else if (rtt_ms < 150) { state = "fair"; state_text = "FAIR"; }
                    else { state = "poor"; state_text = "POOR"; }
                }
            }
            let link_tag = usb_link ? "USB" : "NET";
            lat_val.innerHTML = `${rtt_text} <span class="debug-hud__badge debug-hud__badge--${state}">${state_text}</span> <span style="color:var(--fg-muted);font-size:9px;font-weight:700">${link_tag}</span>`;
        }
    }

    // 3. Video / Stream
    if (show_vid) {
        const vid_val = document.getElementById("debug_hud_vid_val");
        if (vid_val) {
            let res = (video_el && video_el.videoWidth) ? `${video_el.videoWidth}×${video_el.videoHeight}` : (settings.scale_video_output?.value || "—");
            let buf_s = 0;
            if (video_el && video_el.buffered && video_el.buffered.length) {
                buf_s = video_el.buffered.end(video_el.buffered.length - 1) - video_el.currentTime;
                if (!isFinite(buf_s) || buf_s < 0) buf_s = 0;
            }
            let text = `${res} · ${buf_s.toFixed(2)}s buf`;
            if (adaptive_factor < 0.999) {
                text += ` · ${Math.round(adaptive_factor * 100)}%`;
            }
            vid_val.textContent = text;
        }
    }

    // 4. Host & Encode
    if (show_host && perf_last_host) {
        const host_val = document.getElementById("debug_hud_host_val");
        if (host_val) {
            host_val.textContent = perf_last_host.replace(/^HOST\s+/, '');
        }
    }

    // 4. Pointer / Input
    if (show_ptr) {
        const ptr_val = document.getElementById("debug_hud_ptr_val");
        if (ptr_val) {
            if (last_pointer_event) {
                let age = Date.now() - last_pointer_event.time;
                if (age > 3000) {
                    ptr_val.innerHTML = `<span style="color:var(--fg-muted)">Idle (${last_pointer_event.pointerType})</span>`;
                } else {
                    let type = last_pointer_event.pointerType.toUpperCase();
                    let coords = `${last_pointer_event.clientX},${last_pointer_event.clientY}`;
                    let extra = "";
                    if (last_pointer_event.pointerType === "pen" || last_pointer_event.pressure > 0) {
                        extra += ` · P:${last_pointer_event.pressure.toFixed(2)}`;
                    }
                    if (last_pointer_event.tiltX !== 0 || last_pointer_event.tiltY !== 0) {
                        extra += ` · ${last_pointer_event.tiltX}°,${last_pointer_event.tiltY}°`;
                    }
                    ptr_val.textContent = `${type} (${coords})${extra}`;
                }
            } else {
                ptr_val.textContent = "Idle";
            }
        }
    }
}

function set_debug_overlay_enabled(enabled: boolean) {
    if (debug_overlay) {
        debug_overlay.classList.toggle("hide", !enabled);
    }
    let debug_options = document.getElementById("debug_options");
    if (debug_options) {
        debug_options.classList.toggle("hide", !enabled);
    }
    if (enabled) {
        update_debug_overlay();
        if (debug_overlay_timer === null) {
            debug_overlay_timer = window.setInterval(update_debug_overlay, 250);
        }
        if (video_el && typeof (video_el as any).requestVideoFrameCallback === "function" && perf_last_vframe_ts === null) {
            (video_el as any).requestVideoFrameCallback(perf_on_vframe);
        }
    } else {
        if (debug_overlay_timer !== null) {
            clearInterval(debug_overlay_timer);
            debug_overlay_timer = null;
        }
    }
}

// ── Session role (BUILD-SPEC D7) ───────────────────────────────────────────────
// The PC hands the client its role via the URL (?role=display | ?role=drawing).
// "display" is a passive video surface: it hides all input/drawing chrome and
// attaches no input listeners. Anything else (incl. missing/unknown) → "drawing",
// the full existing behavior, so nothing regresses.
type SessionRole = "display" | "drawing";
let session_role: SessionRole = "drawing";

// ?capturable=<index|name-substring> (BUILD-SPEC D7): lets the PC point a display client at a
// specific monitor — e.g. the Weylus virtual display — without touching the settings dropdown.
// Resolved against the capturable list every time it arrives: a bare number is used as the index,
// otherwise the first capturable whose name contains the substring (case-insensitive) is picked.
// Read once in init(). Null → honor the dropdown as before (nothing regresses).
let forced_capturable: string | null = null;

function is_passive_display(): boolean {
    return session_role === "display";
}

// Resolve a ?capturable= selector against the current capturable names. A bare integer is used
// as the index directly; anything else matches the first name containing it (case-insensitive),
// e.g. "DISPLAY49" → "Desktop \\.\DISPLAY49 (captrs)". Returns null when nothing matches.
function match_capturable(sel: string, names: string[]): number | null {
    if (/^\d+$/.test(sel)) {
        let i = Number(sel);
        return i >= 0 && i < names.length ? i : null;
    }
    let low = sel.toLowerCase();
    for (let i = 0; i < names.length; i++) {
        if (names[i].toLowerCase().includes(low))
            return i;
    }
    return null;
}

// ── Perf instrumentation (BUILD-SPEC "Instrumentation module" / D12) ────────────
// Client half of the two-sided instrumentation. Entirely gated behind ?perf=1: when
// the param is absent, `perf_enabled` stays false and none of this runs — no HUD, no
// requestVideoFrameCallback loop, no ClientMetrics sent — so the latency-critical path
// is untouched. Correlates with the Rust host (feature = "instrumentation") by
// wall-clock windows via the ClientMetrics/HostMetrics wire messages.
let perf_enabled = false;
let perf_hud: HTMLElement | null = null;
let perf_frame_times: number[] = [];   // frame intervals (ms) this window, for p99
let perf_last_vframe_ts: number | null = null;
let perf_presented_prev = 0;           // totalVideoFrames at last flush
let perf_dropped_prev = 0;             // droppedVideoFrames at last flush
let perf_last_host = "";               // last host summary line for the HUD

function percentile(sorted: number[], p: number): number {
    if (sorted.length === 0) return 0;
    let rank = Math.ceil((p / 100) * sorted.length);
    return sorted[Math.min(sorted.length - 1, Math.max(0, rank - 1))];
}

function perf_on_vframe(now: number, _meta: any) {
    if (perf_last_vframe_ts !== null)
        perf_frame_times.push(now - perf_last_vframe_ts);
    perf_last_vframe_ts = now;
    // Re-arm; requestVideoFrameCallback fires once per presented frame.
    if (video_el && typeof (video_el as any).requestVideoFrameCallback === "function")
        (video_el as any).requestVideoFrameCallback(perf_on_vframe);
}

// Called once/sec. Computes the client-side schema, sends it to the host, updates the HUD.
function perf_flush() {
    let times = perf_frame_times;
    perf_frame_times = [];
    let presented_fps = times.length;  // frames presented in the ~1s window
    times.sort((a, b) => a - b);
    let p99 = percentile(times, 99);

    let dropped_ratio = 0;
    let q = (video_el as any).getVideoPlaybackQuality
        ? (video_el as any).getVideoPlaybackQuality() : null;
    if (q) {
        let d_presented = q.totalVideoFrames - perf_presented_prev;
        let d_dropped = q.droppedVideoFrames - perf_dropped_prev;
        perf_presented_prev = q.totalVideoFrames;
        perf_dropped_prev = q.droppedVideoFrames;
        if (d_presented > 0) dropped_ratio = d_dropped / d_presented;
    }

    let mse_buffer_s = 0;
    if (video_el && video_el.buffered && video_el.buffered.length)
        mse_buffer_s = video_el.buffered.end(video_el.buffered.length - 1) - video_el.currentTime;

    last_perf_metrics = {
        presented_fps: presented_fps,
        p99_frame_ms: p99,
        dropped_ratio: dropped_ratio,
        mse_buffer_s: isFinite(mse_buffer_s) ? mse_buffer_s : 0,
    };

    if (perf_enabled) {
        let report = {
            client_ts_ms: Date.now(),
            presented_fps: presented_fps,
            p99_frame_ms: p99,
            dropped_ratio: dropped_ratio,
            e2e_latency_ms: rtt_ms === null ? 0 : rtt_ms,
            mse_buffer_s: isFinite(mse_buffer_s) ? mse_buffer_s : 0,
        };
        if (webSocket && webSocket.readyState === WebSocket.OPEN)
            webSocket.send(JSON.stringify({ "ClientMetrics": report }));

        if (perf_hud) {
            perf_hud.textContent =
                "CLIENT  fps " + presented_fps
                + "  p99 " + p99.toFixed(1) + "ms"
                + "  drop " + (dropped_ratio * 100).toFixed(2) + "%"
                + "  buf " + mse_buffer_s.toFixed(2) + "s"
                + "  rtt " + (rtt_ms === null ? "—" : Math.round(rtt_ms) + "ms")
                + (perf_last_host ? "\n" + perf_last_host : "");
        }
    }
    update_debug_overlay();
    setTimeout(perf_flush, 1000);
}

function perf_on_host_metrics(h: any) {
    perf_last_host =
        "HOST    fps " + h.capture_fps.toFixed(1)
        + "  enc p50/p99 " + h.encode_ms_p50.toFixed(1) + "/" + h.encode_ms_p99.toFixed(1) + "ms"
        + "  q " + h.queue_depth
        + "  " + (h.bytes_per_frame / 1024).toFixed(1) + "KB/f";
    update_debug_overlay();
}

function perf_init() {
    perf_enabled = new URLSearchParams(window.location.search).get("perf") === "1";
    if (perf_enabled) {
        perf_hud = document.createElement("pre");
        perf_hud.id = "perf_hud";
        perf_hud.style.cssText =
            "position:fixed;top:8px;left:8px;z-index:9999;margin:0;padding:6px 8px;"
            + "font:11px/1.4 ui-monospace,monospace;color:#0f0;background:rgba(0,0,0,.6);"
            + "border-radius:6px;white-space:pre;pointer-events:none;";
        document.body.appendChild(perf_hud);
    }
    if (typeof (video_el as any).requestVideoFrameCallback === "function")
        (video_el as any).requestVideoFrameCallback(perf_on_vframe);
    setTimeout(perf_flush, 1000);
}

// ── Link type (BUILD-SPEC D5) ──────────────────────────────────────────────────
// The PC hands the client the link type via the URL (?link=usb). On the fat,
// reliable USB link we pin adaptive quality OFF so the picture holds a steady
// high quality instead of dipping. Missing/anything-else → adaptive behaves as
// the user's checkbox says (the Wi-Fi default), so nothing regresses.
let usb_link = false;

// ── PC-managed session (BUILD-SPEC D6/D7) ──────────────────────────────────────
// When the desktop launches the shell it passes the device Profile's absolute
// video (?w=&h=&fps=) and input (?input=). In that case the PC is the single
// source of truth: the client applies these, pins quality steady (adaptive off),
// and hides the now-redundant server-owned controls. No params (standalone LAN
// browser) → everything stays editable, nothing regresses.
let pc_managed = false;
let forced_w = 0;
let forced_h = 0;

// ── Connection / reconnect state ───────────────────────────────────────────────
let webSocket: WebSocket;
let ws_url: string;
let video_el: HTMLVideoElement;
let reconnect_attempts = 0;
let reconnect_timer: number | null = null;
let user_closed = false;      // set on page unload so we don't fight the browser
let is_connected = false;     // socket open (independent of the config handshake)
let handlers_ready = false;   // pointer/keyboard handlers wired for the current socket

// ── Link-quality / latency state ───────────────────────────────────────────────
let rtt_ms: number | null = null;
let ping_timer: number | null = null;

// ── Adaptive quality state ─────────────────────────────────────────────────────
let adaptive_factor = 1.0;    // multiplies the user's max resolution, in [0.25, 1.0]
let adaptive_good_streak = 0; // consecutive healthy checks before stepping quality back up
let max_buffer_lag = 0;       // worst video buffer lag (s) observed since the last check

function get_video_render_rect(): DOMRect {
    let video = document.getElementById("video") as HTMLVideoElement;
    let vw = (video && video.videoWidth > 0) ? video.videoWidth : window.innerWidth;
    let vh = (video && video.videoHeight > 0) ? video.videoHeight : window.innerHeight;
    let screenW = window.innerWidth;
    let screenH = window.innerHeight;

    if (settings && settings.stretched_video()) {
        return new DOMRect(0, 0, screenW, screenH);
    }

    let videoAspect = vw / vh;
    let screenAspect = screenW / screenH;

    let renderW = screenW;
    let renderH = screenH;
    let left = 0;
    let top = 0;

    if (screenAspect > videoAspect) {
        // Screen is wider than video (pillarbox: black bars on left/right)
        renderW = screenH * videoAspect;
        renderH = screenH;
        left = (screenW - renderW) / 2;
        top = 0;
    } else {
        // Screen is taller than video (letterbox: black bars on top/bottom)
        renderW = screenW;
        renderH = screenW / videoAspect;
        left = 0;
        top = (screenH - renderH) / 2;
    }

    return new DOMRect(left, top, renderW, renderH);
}

class PEvent {
    event_type: string;
    pointer_id: number;
    timestamp: number;
    is_primary: boolean;
    pointer_type: string;
    button: number;
    buttons: number;
    x: number;
    y: number;
    // movement_x: number;
    // movement_y: number;
    pressure: number;
    tilt_x: number;
    tilt_y: number;
    twist: number;
    width: number;
    height: number;

    constructor(eventType: string, event: PointerEvent, targetRect: DOMRect) {
        let diag_len = Math.sqrt(targetRect.width * targetRect.width + targetRect.height * targetRect.height)
        this.event_type = eventType.toString();
        this.pointer_id = event.pointerId;
        this.timestamp = Math.round(event.timeStamp * 1000);
        this.is_primary = event.isPrimary;
        this.pointer_type = event.pointerType;
        let btn = event.button;
        // for some reason the secondary and auxiliary buttons are ordered differently for
        // the button and buttons properties
        if (btn == 2)
            btn = 1;
        else if (btn == 1)
            btn = 2;
        this.button = (btn < 0 ? 0 : 1 << btn);
        this.buttons = event.buttons;
        let x_offset = 0;
        let y_offset = 0;
        let x_scale = 1;
        let y_scale = 1;
        if (settings.checks.get("enable_custom_input_areas").checked) {
            let custom_input_area: Rect = null;
            if (event.pointerType == "mouse") {
                custom_input_area = settings.custom_input_areas.mouse;
            } else if (event.pointerType == "touch") {
                custom_input_area = settings.custom_input_areas.touch;
            } else if (event.pointerType == "pen") {
                custom_input_area = settings.custom_input_areas.pen;
            }
            if (custom_input_area) {
                x_scale = custom_input_area.w;
                y_scale = custom_input_area.h;
                x_offset = custom_input_area.x;
                y_offset = custom_input_area.y;
            }
        }
        let normX = (event.clientX - targetRect.left) / targetRect.width;
        let normY = (event.clientY - targetRect.top) / targetRect.height;
        normX = Math.max(0, Math.min(1, normX));
        normY = Math.max(0, Math.min(1, normY));
        this.x = normX * x_scale + x_offset;
        this.y = normY * y_scale + y_offset;
        // this.movement_x = event.movementX ? event.movementX : 0;
        // this.movement_y = event.movementY ? event.movementY : 0;
        this.pressure = Math.max(event.pressure, settings.range_min_pressure.valueAsNumber);
        this.tilt_x = event.tiltX;
        this.tilt_y = event.tiltY;
        this.width = event.width / diag_len;
        this.height = event.height / diag_len;
        this.twist = event.twist;
    }
}

class WEvent {
    dx: number;
    dy: number;
    timestamp: number;

    constructor(event: WheelEvent) {
        /* The WheelEvent can have different scrolling modes that affect how much scrolling
         * should be done. Unfortunately there is not always a way to accurately convert the scroll
         * distance into pixels. Thus the following is a guesstimate and scales the WheelEvent's
         * deltaX/Y values accordingly.
         */
        let scale = 1;
        switch (event.deltaMode) {
            case 0x01: // DOM_DELTA_LINE
                scale = 10;
                break;
            case 0x02: // DOM_DELTA_PAGE
                scale = 1000;
                break;
            default: // DOM_DELTA_PIXEL
        }
        this.dx = Math.round(scale * event.deltaX);
        this.dy = Math.round(scale * event.deltaY);
        this.timestamp = Math.round(event.timeStamp * 1000);
    }
}

// in milliseconds
const fade_time = 5000;

const vs_source = `
  attribute vec3 aVertex;
  uniform float uTime;
  varying lowp vec4 vColor;

  void main() {
    float dt = uTime - aVertex[2];
    gl_Position = vec4(aVertex[0], aVertex[1], 1.0, 1.0);
    vColor = vec4(0.0, 170.0/255.0, 1.0, 1.0) * max(1.0 - dt/${fade_time}.0, 0.0);
  }
`;

const fs_source = `
  varying lowp vec4 vColor;

  void main() {
    gl_FragColor = vColor;
  }
`;

class Painter {
    canvas: HTMLCanvasElement;
    gl: WebGLRenderingContext;

    /* Store lines currently being drawn.
     *
     * Keys are pointerIds, values are an array of the last position (x, y), thickness and event
     * time and another array with vertices to be used by webgl. Each vertex is made of 3 floats, x
     * and y coordinates and the event time. Vertices always come in pairs of two. Two such vertices
     * describe the edges of the line to be drawn with regard to it's thickness. TRIANGLE_STRIP is
     * then used to connect them and draw an actual line with some thickness depending on the
     * pressure applied.
     */
    lines_active: Map<number, [[number, number, number, number], number[]]>

    // Array of vertices that are not actively drawn anymore and do not need updates, except
    // removing them after they faded away.
    lines_old: number[][];
    vertex_attr: GLint;
    vertex_buffer: WebGLBuffer;
    time_attr: WebGLUniformLocation;
    initialized: boolean;

    constructor(canvas: HTMLCanvasElement) {
        this.canvas = canvas;
        canvas.width = window.innerWidth * window.devicePixelRatio;
        canvas.height = window.innerHeight * window.devicePixelRatio;
        this.gl = canvas.getContext("webgl");
        if (this.gl) {
            this.lines_active = new Map();
            this.lines_old = [];
            this.setupWebGL();
        }
    }

    loadShader(type, source): WebGLShader {
        let gl = this.gl;
        const shader = gl.createShader(type);
        gl.shaderSource(shader, source);
        gl.compileShader(shader);
        if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
            log(LogLevel.WARN, "Failed to compile shaders: " + gl.getShaderInfoLog(shader));
            gl.deleteShader(shader);
            return null;
        }
        return shader;
    }

    setupWebGL() {
        let gl = this.gl;
        gl.enable(gl.BLEND);
        gl.clearColor(0, 0, 0, 0);
        gl.clear(gl.COLOR_BUFFER_BIT);

        const vertex_shader = this.loadShader(gl.VERTEX_SHADER, vs_source);
        const fragment_shader = this.loadShader(gl.FRAGMENT_SHADER, fs_source);
        if (!vertex_shader || !fragment_shader)
            return;
        const shader_program = gl.createProgram();
        gl.attachShader(shader_program, vertex_shader);
        gl.attachShader(shader_program, fragment_shader);
        gl.linkProgram(shader_program);

        if (!gl.getProgramParameter(shader_program, gl.LINK_STATUS)) {
            log(LogLevel.WARN, "Unable to initialize the shader program: " + gl.getProgramInfoLog(shader_program));
            return;
        }
        this.vertex_attr = gl.getAttribLocation(shader_program, "aVertex");
        this.time_attr = gl.getUniformLocation(shader_program, "uTime");
        this.vertex_buffer = gl.createBuffer();
        gl.bindBuffer(gl.ARRAY_BUFFER, this.vertex_buffer);
        gl.vertexAttribPointer(this.vertex_attr, 3, gl.FLOAT, false, 0, 0);
        gl.enableVertexAttribArray(this.vertex_attr);
        gl.useProgram(shader_program);
        this.initialized = true;
        requestAnimationFrame(() => this.render());
    }

    render() {
        // only do work if necessary
        if (!check_video.checked && (this.lines_active.size > 0 || this.lines_old.length > 0)) {
            if (this.lines_old.length > 0) {
                if (performance.now() - this.lines_old[0][this.lines_old[0].length - 1] > fade_time)
                    this.lines_old.shift();
            }
            let gl = this.gl;
            gl.viewport(0, 0, this.canvas.width, this.canvas.height);
            gl.clear(gl.COLOR_BUFFER_BIT);
            gl.uniform1f(this.time_attr, performance.now());
            gl.bindBuffer(gl.ARRAY_BUFFER, this.vertex_buffer);
            for (let vertices of this.lines_old) {
                gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(vertices), gl.DYNAMIC_DRAW);
                gl.drawArrays(gl.TRIANGLE_STRIP, 0, vertices.length / 3)
            }
            for (let [_, vertices] of this.lines_active.values()) {
                // sometimes there are no linesegments because there has been only a single
                // PointerEvent
                if (vertices.length == 0)
                    continue;
                gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(vertices), gl.DYNAMIC_DRAW);
                gl.drawArrays(gl.TRIANGLE_STRIP, 0, vertices.length / 3)
            }
        }
        requestAnimationFrame(() => this.render());
    }

    appendEventToLine(event: PointerEvent) {
        let line = this.lines_active.get(event.pointerId);
        if (!line) {
            line = [null, []];
            this.lines_active.set(event.pointerId, line)
        }
        let max_pixels = Math.max(this.canvas.width, this.canvas.height);
        let x = event.clientX * window.devicePixelRatio / this.canvas.width * 2 - 1;
        let y = 1 - event.clientY * window.devicePixelRatio / this.canvas.height * 2;
        let delta = event.pressure + 0.4;
        let t = performance.now();
        // to draw a line segment, there has to be some previous position
        if (line[0]) {
            let [x0, y0, delta0, t0] = line[0];
            // get vector perpendicular to the linesegment to calculate quadrangel around the
            // segment with appropriate thickness
            let dx = (y - y0);
            let dy = -(x - x0);
            let dd = Math.sqrt(dx ** 2 + dy ** 2);
            if (dd == 0) {
                return;
            }
            dx = dx / dd * max_pixels / this.canvas.width * 0.004;
            dy = dy / dd * max_pixels / this.canvas.height * 0.004;

            if (line[1].length == 0)
                line[1].push(
                    x0 + delta0 * dx, y0 + delta0 * dy, t0, x0 - delta0 * dx, y0 - delta0 * dy, t0,
                );
            line[1].push(
                x + delta * dx, y + delta * dy, t, x - delta * dx, y - delta * dy, t
            )
        }
        line[0] = [x, y, delta, t];
    }

    onstart(event: PointerEvent) {
        this.appendEventToLine(event);
    }

    onmove(event: PointerEvent) {
        if (this.lines_active.has(event.pointerId)) {
            const events = typeof event.getCoalescedEvents === 'function' ? event.getCoalescedEvents() : [event];
            for (const e of events) {
                this.appendEventToLine(e);
            }
        }
    }

    onstop(event: PointerEvent) {
        let lines = this.lines_active.get(event.pointerId);
        if (lines) {
            if (lines[1].length > 0)
                this.lines_old.push(lines[1]);
            this.lines_active.delete(event.pointerId);
        }
    }
}

class PointerHandler {
    webSocket: WebSocket;
    pointerTypes: string[];

    constructor(webSocket: WebSocket) {
        let video = document.getElementById("video");
        let canvas = document.getElementById("canvas");
        this.webSocket = webSocket;
        this.pointerTypes = settings.pointer_types();

        video.onpointerdown = (e) => this.onEvent(e, "pointerdown");
        video.onpointerup = (e) => this.onEvent(e, "pointerup");
        video.onpointercancel = (e) => this.onEvent(e, "pointercancel");
        video.onpointermove = (e) => this.onEvent(e, "pointermove");
        video.onpointerout = (e) => this.onEvent(e, "pointerout");
        video.onpointerleave = (e) => this.onEvent(e, "pointerleave");
        video.onpointerenter = (e) => this.onEvent(e, "pointerenter");
        video.onpointerover = (e) => this.onEvent(e, "pointerover");

        let painter: Painter;
        if (!settings.checks.get("energysaving").checked)
            painter = new Painter(canvas as HTMLCanvasElement);

        if (painter && painter.initialized) {
            canvas.onpointerdown = (e) => { this.onEvent(e, "pointerdown"); painter.onstart(e); };
            canvas.onpointerup = (e) => { this.onEvent(e, "pointerup"); painter.onstop(e); };
            canvas.onpointercancel = (e) => { this.onEvent(e, "pointercancel"); painter.onstop(e); };
            canvas.onpointermove = (e) => { this.onEvent(e, "pointermove"); painter.onmove(e); };
            canvas.onpointerout = (e) => { this.onEvent(e, "pointerout"); painter.onstop(e); };
            canvas.onpointerleave = (e) => { this.onEvent(e, "pointerleave"); painter.onstop(e); };
            canvas.onpointerenter = (e) => { this.onEvent(e, "pointerenter"); painter.onmove(e); };
            canvas.onpointerover = (e) => { this.onEvent(e, "pointerover"); painter.onmove(e); };
        } else {
            canvas.onpointerdown = (e) => this.onEvent(e, "pointerdown");
            canvas.onpointerup = (e) => this.onEvent(e, "pointerup");
            canvas.onpointercancel = (e) => this.onEvent(e, "pointercancel");
            canvas.onpointermove = (e) => this.onEvent(e, "pointermove");
            canvas.onpointerout = (e) => this.onEvent(e, "pointerout");
            canvas.onpointerleave = (e) => this.onEvent(e, "pointerleave");
            canvas.onpointerenter = (e) => this.onEvent(e, "pointerenter");
            canvas.onpointerover = (e) => this.onEvent(e, "pointerover");
        }

        // This is a workaround for the following Safari/WebKit bug:
        // https://bugs.webkit.org/show_bug.cgi?id=217430
        // I have no idea why this works but it does.
        video.ontouchmove = (e) => e.preventDefault();
        canvas.ontouchmove = (e) => e.preventDefault();

        for (let elem of [video, canvas]) {
            elem.onwheel = (e) => {
                this.webSocket.send(JSON.stringify({ "WheelEvent": new WEvent(e) }));
            }
        }
    }

    onEvent(event: PointerEvent, event_type: string) {
        last_pointer_event = {
            type: event_type,
            pointerType: event.pointerType || "mouse",
            clientX: Math.round(event.clientX),
            clientY: Math.round(event.clientY),
            pressure: event.pressure || 0,
            tiltX: event.tiltX || 0,
            tiltY: event.tiltY || 0,
            buttons: event.buttons || 0,
            time: Date.now()
        };

        if (settings && settings.checks.get("enable_debug_overlay")?.checked) {
            update_debug_overlay();

            if (settings.checks.get("debug_show_raw_events")?.checked) {
                let props = [
                    "altKey",
                    "altitudeAngle",
                    "azimuthAngle",
                    "button",
                    "buttons",
                    "clientX",
                    "clientY",
                    "ctrlKey",
                    "height",
                    "isPrimary",
                    "metaKey",
                    "movementX",
                    "movementY",
                    "offsetX",
                    "offsetY",
                    "pageX",
                    "pageY",
                    "pointerId",
                    "pointerType",
                    "pressure",
                    "screenX",
                    "screenY",
                    "shiftKey",
                    "tangentialPressure",
                    "tiltX",
                    "tiltY",
                    "timeStamp",
                    "twist",
                    "type",
                    "width",
                    "x",
                    "y",
                ];
                let raw_box = document.getElementById("debug_hud_raw_box");
                if (raw_box) {
                    if (!last_pointer_data) {
                        last_pointer_data = {};
                        raw_box.innerHTML = "";
                        for (let prop of props) {
                            let span_id = `prop_${prop}_span`;
                            let span = document.createElement("span");
                            span.id = span_id;
                            raw_box.appendChild(span);
                            raw_box.appendChild(document.createElement("br"));
                        }
                    }
                    for (let prop of props) {
                        let span_id = `prop_${prop}_span`;
                        let span = document.getElementById(span_id);
                        if (span) {
                            let v = (event as any)[prop];
                            span.textContent = `${prop}: ${v}`;
                            if ((last_pointer_data as any)[prop] == v) {
                                span.classList.remove("updated");
                            } else {
                                span.classList.add("updated");
                                (last_pointer_data as any)[prop] = v;
                            }
                        }
                    }
                }
            }
        }
        let allowed = settings ? settings.pointer_types() : this.pointerTypes;
        if (allowed.includes(event.pointerType)) {
            let rect = get_video_render_rect();
            const events = event_type === "pointermove" && typeof event.getCoalescedEvents === 'function' ? event.getCoalescedEvents() : [event];
            for (let event of events) {
                this.webSocket.send(
                    JSON.stringify(
                        {
                            "PointerEvent": new PEvent(
                                event_type,
                                event,
                                rect
                            )
                        }
                    )
                );
            }
            if (settings.visible) {
                settings.hide();
            }
        }
    }
}

class KEvent {
    event_type: string;
    code: string;
    key: string;
    location: number;
    alt: boolean;
    ctrl: boolean;
    shift: boolean;
    meta: boolean;

    constructor(event_type: string, event: KeyboardEvent) {
        this.event_type = event_type;
        this.code = event.code;
        this.key = event.key;
        this.location = event.location;
        this.alt = event.altKey;
        this.ctrl = event.ctrlKey;
        this.shift = event.shiftKey;
        this.meta = event.metaKey;
    }
}

class KeyboardHandler {
    webSocket: WebSocket;

    constructor(webSocket: WebSocket) {
        this.webSocket = webSocket;

        let d = document;
        let s = document.getElementById("settings")

        // Consume all KeyboardEvents, except the settings menu is open.
        // this avoids making the main/video/canvas element focusable by using
        // a tabindex which interferes with PointerEvent than can be considered
        // hovering.

        function settings_hidden() {
            return s.classList.contains("hide") || s.classList.contains("vanish");
        }

        d.onkeydown = (e) => {
            if (!settings_hidden())
                return true;
            if (e.repeat)
                return this.onEvent(e, "repeat");
            return this.onEvent(e, "down");
        };
        d.onkeyup = (e) => {
            if (!settings_hidden())
                return true;
            return this.onEvent(e, "up");
        };
        d.onkeypress = (e) => {
            if (!settings_hidden())
                return true;
            e.preventDefault();
            e.stopPropagation();
            return false;
        };
    }

    onEvent(event: KeyboardEvent, event_type: string) {
        this.webSocket.send(JSON.stringify({ "KeyboardEvent": new KEvent(event_type, event) }));
        event.preventDefault();
        event.stopPropagation();
        return false;
    }
}

function frame_rate_stats() {
    let t = performance.now();
    let fps = Math.round(frame_count / (t - last_fps_calc) * 10000) / 10;
    fps_out.value = fps.toString();
    frame_count = 0;
    last_fps_calc = t;
    evaluate_adaptive(fps);
    update_debug_overlay();
    setTimeout(() => frame_rate_stats(), 1500);
}

function handle_messages(
    webSocket: WebSocket,
    video: HTMLVideoElement,
    onConfigOk: Function,
    onConfigError: Function,
    onCapturableList: Function,
) {
    let mediaSource: MediaSource = null;
    let sourceBuffer: SourceBuffer = null;
    let queue = [];
    const MAX_BUFFER_LENGTH = 20;  // In seconds
    // Throttle for stream-restart recovery so a burst of append errors can't spam the server
    // with config requests (each restart is a fresh MediaSource + IDR).
    let last_recover = 0;
    let recover_timer: number | null = null;
    function recover() {
        if (recover_timer !== null)
            return;
        recover_timer = window.setTimeout(() => {
            recover_timer = null;
            last_recover = Date.now();
            settings.send_server_config();
        }, Math.max(0, last_recover + 1000 - Date.now()));
    }
    function upd_buf() {
        if (sourceBuffer == null)
            return;
        if (!sourceBuffer.updating && queue.length > 0 && mediaSource.readyState == "open") {
            let buffer_length = 0;
            if (sourceBuffer.buffered.length) {
                // Assume only one time range...
                buffer_length = sourceBuffer.buffered.end(0) - sourceBuffer.buffered.start(0);
            }
            if (buffer_length > MAX_BUFFER_LENGTH) {
                sourceBuffer.remove(0, sourceBuffer.buffered.end(0) - MAX_BUFFER_LENGTH / 2);
                // This will trigger updateend when finished
            } else {
                try {
                    sourceBuffer.appendBuffer(queue.shift());
                } catch (err) {
                    log(LogLevel.DEBUG, "Error appending to sourceBuffer:" + err);
                    // Clearing the buffer alone strands the decoder with no reference until the
                    // next IDR (gray screen that slowly repaints). Instead, request a fresh stream
                    // so the server sends a new init segment + keyframe. Throttled so a burst of
                    // errors doesn't spam config requests.
                    queue = [];
                    if (sourceBuffer.updating)
                        sourceBuffer.abort();
                    try { sourceBuffer.remove(0, Infinity); } catch (_) {}
                    recover();
                }
            }
        }
    }
    webSocket.onmessage = (event: MessageEvent) => {
        if (typeof event.data == "string") {
            let msg = JSON.parse(event.data);
            if (typeof msg == "string") {
                if (msg == "NewVideo") {
                    let MS = window.ManagedMediaSource ? window.ManagedMediaSource : window.MediaSource;
                    let source: MediaSource = new MS();
                    mediaSource = source;
                    sourceBuffer = null;
                    queue = []; // fragments of the previous stream
                    URL.revokeObjectURL(video.src);
                    video.src = URL.createObjectURL(source);
                    source.addEventListener("sourceopen", (_) => {
                        // Replaced by a newer stream before it opened.
                        if (source !== mediaSource)
                            return;
                        let mimeType = 'video/mp4; codecs="avc1.4D403D"';
                        if (!MS.isTypeSupported(mimeType))
                            mimeType = "video/mp4";
                        sourceBuffer = source.addSourceBuffer(mimeType);
                        sourceBuffer.addEventListener("updateend", upd_buf);
                        // try to recover from errors by restarting the video
                        sourceBuffer.onerror = recover;
                        upd_buf();
                    })
                } else if (msg == "ConfigOk") {
                    onConfigOk();
                }
            } else if (typeof msg == "object") {
                if ("CapturableList" in msg)
                    onCapturableList(msg["CapturableList"]);
                else if ("Pong" in msg)
                    on_pong(msg["Pong"]);
                else if ("HostMetrics" in msg)
                    perf_on_host_metrics(msg["HostMetrics"]);
                else if ("HostStandby" in msg) {
                    host_in_standby = !!msg["HostStandby"];
                    if (settings && settings.checks.get("standby_follow_pc")?.checked)
                        set_standby_active(host_in_standby);
                }
                else if ("Error" in msg)
                    alert(msg["Error"]);
                else if ("ConfigError" in msg) {
                    onConfigError(msg["ConfigError"]);
                } else if ("CustomInputAreas" in msg) {
                    settings.custom_input_areas = msg["CustomInputAreas"];
                    settings.checks.get("enable_custom_input_areas").checked = true;
                    settings.save_settings();
                }
            }

            return;
        }

        // not a string -> got a video frame
        queue.push(event.data);
        upd_buf();
        frame_count += 1;

        // Smooth low-latency playback pacing & catch-up
        if (video.paused) {
            video.muted = true;
            video.play().catch(() => {});
        }

        if (video.seekable.length > 0) {
            let seek_time = video.seekable.end(video.seekable.length - 1);
            let lag = seek_time - video.currentTime;
            if (isFinite(lag) && lag > max_buffer_lag)
                max_buffer_lag = lag;

            if (isFinite(lag) && isFinite(seek_time)) {
                let aggressive = settings ? settings.check_aggressive_seek.checked : false;
                if (aggressive && lag > 0.4) {
                    // Only seek if significantly backed up (e.g. after tab switch / backgrounding)
                    video.currentTime = seek_time;
                    video.playbackRate = 1.0;
                } else if (lag > 0.025) {
                    // Smooth continuous speedup up to 1.20x to drain the buffer seamlessly
                    video.playbackRate = Math.min(1.20, 1.0 + lag);
                } else if (lag <= 0.010) {
                    if (video.playbackRate !== 1.0) video.playbackRate = 1.0;
                }
            }
        }
    }
}

let host_in_standby = false;
let standby_active = false;
let standby_idle_timer: number | null = null;
let standby_clock_timer: number | null = null;

function apply_standby_style(style: string) {
    let overlay = document.getElementById("standby_overlay");
    if (!overlay)
        return;
    overlay.classList.toggle("standby-overlay--animated", style === "animated");
    overlay.classList.toggle("standby-overlay--black", style !== "animated");
}

function update_standby_clock() {
    let now = new Date();
    let el = document.getElementById("standby_clock");
    if (el) {
        let h = String(now.getHours()).padStart(2, "0");
        let m = String(now.getMinutes()).padStart(2, "0");
        el.textContent = `${h}:${m}`;
    }
    let date_el = document.getElementById("standby_date");
    if (date_el) {
        date_el.textContent = now.toLocaleDateString(undefined, {
            weekday: "long",
            month: "short",
            day: "numeric",
        });
    }
}

function set_standby_active(active: boolean) {
    if (standby_active === active)
        return;
    standby_active = active;
    let overlay = document.getElementById("standby_overlay");
    if (overlay) {
        overlay.classList.toggle("hide", !active);
        overlay.setAttribute("aria-hidden", active ? "false" : "true");
    }
    if (active) {
        let hint = document.getElementById("standby_hint");
        if (hint) {
            let waiting_pc = !!(settings?.checks.get("standby_follow_pc")?.checked && host_in_standby);
            hint.textContent = waiting_pc ? "Standby · Waiting for PC" : "Standby · Tap to wake";
        }
        update_standby_clock();
        if (standby_clock_timer === null)
            standby_clock_timer = window.setInterval(update_standby_clock, 15000);
        if (settings && settings.webSocket && settings.webSocket.readyState === WebSocket.OPEN)
            settings.webSocket.send('"PauseVideo"');
    } else {
        if (standby_clock_timer !== null) {
            window.clearInterval(standby_clock_timer);
            standby_clock_timer = null;
        }
        if (settings && settings.video_enabled() && settings.webSocket && settings.webSocket.readyState === WebSocket.OPEN)
            settings.webSocket.send('"ResumeVideo"');
    }
}

function reset_standby_timer() {
    if (standby_idle_timer !== null) {
        window.clearTimeout(standby_idle_timer);
        standby_idle_timer = null;
    }
    if (!settings)
        return;
    if (settings.checks.get("standby_follow_pc")?.checked)
        return;
    let secs = settings.standby_timer_select ? Number(settings.standby_timer_select.value) : 0;
    if (secs > 0) {
        standby_idle_timer = window.setTimeout(() => {
            standby_idle_timer = null;
            set_standby_active(true);
        }, secs * 1000);
    }
}

function on_standby_activity() {
    if (standby_active && !(settings?.checks.get("standby_follow_pc")?.checked && host_in_standby))
        set_standby_active(false);
    reset_standby_timer();
}

function check_apis() {
    let apis = [
        {
            attrs: ["MediaSource", "ManagedMediaSource"],
            msg: "This browser doesn't support MSE/MMS required to playback video stream, try upgrading!"
        },
        {
            attrs: ["PointerEvent"],
            msg: "This browser doesn't support PointerEvents, input will not work, try upgrading!"
        },
    ];

    outer:
    for (let d of apis) {
        for (let attr of d.attrs) {
            if (attr in window) {
                continue outer;
            }
        }
        log(LogLevel.ERROR, d.msg);
    }
}

// ── Connection status affordance ──────────────────────────────────────────────
// Updates the #conn_status pill and #connection_overlay introduced in the modernized HTML.
// If elements are absent (older HTML), these calls are no-ops.
function set_conn_status(state: "connecting" | "reconnecting" | "connected" | "disconnected" | "no-signal", label: string) {
    let el = document.getElementById("conn_status");
    if (el) {
        let lbl = el.querySelector(".conn-status__label");
        el.className = "conn-status conn-status--" + state;
        if (lbl) lbl.textContent = label;
    }

    let overlay = document.getElementById("connection_overlay");
    if (overlay) {
        if (state === "connected") {
            overlay.classList.add("hide");
        } else {
            overlay.classList.remove("hide");
            overlay.className = "connection-overlay connection-overlay--" + state;

            let titleEl = overlay.querySelector<HTMLElement>(".connection-overlay__title");
            let textEl = overlay.querySelector<HTMLElement>(".connection-overlay__text");
            let subEl = overlay.querySelector<HTMLElement>(".connection-overlay__sub");

            switch (state) {
                case "connecting":
                    if (titleEl) titleEl.textContent = "Connecting to Weylus Host";
                    if (textEl) textEl.textContent = label || "Establishing low-latency stream...";
                    if (subEl) subEl.textContent = "Make sure the Weylus desktop panel is running on your host machine.";
                    break;
                case "reconnecting":
                    if (titleEl) titleEl.textContent = "Reconnecting to Host...";
                    if (textEl) textEl.textContent = label || "Signal interrupted. Retrying...";
                    if (subEl) subEl.textContent = "Make sure the Weylus desktop panel is running and your tablet is on the same network.";
                    break;
                case "disconnected":
                    if (titleEl) titleEl.textContent = "Disconnected from Weylus";
                    if (textEl) textEl.textContent = label || "Connection closed.";
                    if (subEl) subEl.textContent = "Please check the desktop host panel and refresh the page to reconnect.";
                    break;
                case "no-signal":
                    if (titleEl) titleEl.textContent = "No Display Stream";
                    if (textEl) textEl.textContent = label || "Video stream is paused.";
                    if (subEl) subEl.textContent = "Enable video in settings or select an active window on the host.";
                    break;
            }
        }
    }
}

// ── Slider fill (WebKit doesn't support ::-moz-range-progress) ───────────────
// Sets a CSS custom property --slider-pct on each range so the track fill
// can be painted via a linear-gradient on the runnable track.
function update_slider_fill(input: HTMLInputElement) {
    let min = parseFloat(input.min) || 0;
    let max = parseFloat(input.max) || 100;
    let val = input.valueAsNumber;
    let pct = ((val - min) / (max - min)) * 100;
    input.style.setProperty("--slider-pct", pct.toFixed(2) + "%");
}

function init_slider_fills() {
    document.querySelectorAll<HTMLInputElement>("input[type=range]").forEach(inp => {
        update_slider_fill(inp);
        inp.addEventListener("input", () => update_slider_fill(inp));
    });
}

// ── Latency probing (Ping/Pong) ────────────────────────────────────────────────
// The client stamps its own clock into a Ping; the server echoes it back verbatim in
// a Pong, so the round-trip is measured entirely against one clock (no clock sync).
function send_ping() {
    if (webSocket && webSocket.readyState === WebSocket.OPEN)
        webSocket.send(JSON.stringify({ "Ping": Math.round(performance.now()) }));
}

function on_pong(ts: number) {
    let rtt = performance.now() - ts;
    rtt_ms = rtt < 0 ? 0 : rtt;
    update_link_quality();
}

function start_ping() {
    stop_ping();
    send_ping();
    ping_timer = window.setInterval(send_ping, 2000);
}

function stop_ping() {
    if (ping_timer !== null) {
        clearInterval(ping_timer);
        ping_timer = null;
    }
}

// ── Link-quality indicator ─────────────────────────────────────────────────────
function update_link_quality() {
    let container = document.getElementById("link_quality");
    if (!container) return;
    let label = container.querySelector(".link-quality__label");
    let latency = document.getElementById("latency") as HTMLOutputElement;

    let state: string;
    let text: string;
    if (!is_connected) {
        state = "offline"; text = "Offline";
        if (latency) latency.value = "—";
    } else if (rtt_ms === null) {
        state = "unknown"; text = "Measuring…";
        if (latency) latency.value = "—";
    } else {
        if (latency) latency.value = Math.round(rtt_ms) + " ms";
        if (rtt_ms < 60) { state = "good"; text = "Good"; }
        else if (rtt_ms < 150) { state = "fair"; text = "Fair"; }
        else { state = "poor"; text = "Poor"; }
    }
    // Surface active downscaling so the fps/blurriness isn't a mystery.
    if (is_connected && adaptive_factor < 0.999)
        text += " · " + Math.round(adaptive_factor * 100) + "%";

    container.className = "link-quality link-quality--" + state;
    if (label) label.textContent = text;
    update_debug_overlay();
}

// ── Adaptive quality ───────────────────────────────────────────────────────────
// Called every stats tick. Downscales resolution when the client falls behind
// (buffer lag builds up or fps collapses) and gradually restores it once healthy.
function evaluate_adaptive(fps: number) {
    let lag = max_buffer_lag;
    max_buffer_lag = 0;
    if (!settings || !is_connected || !settings.adaptive_enabled() || !settings.video_enabled())
        return;

    let requested_fps = frame_rate_scale(settings.frame_rate_input.valueAsNumber);
    let starved = requested_fps > 0 && fps > 0 && fps < requested_fps * 0.6;
    let changed = false;

    if (lag > 1.0 || starved) {
        let next = Math.max(0.25, adaptive_factor * 0.75);
        if (next < adaptive_factor - 0.001) {
            adaptive_factor = next;
            changed = true;
        }
        adaptive_good_streak = 0;
    } else if (lag < 0.3) {
        adaptive_good_streak += 1;
        if (adaptive_good_streak >= 3 && adaptive_factor < 1) {
            adaptive_factor = Math.min(1, adaptive_factor * 1.25);
            adaptive_good_streak = 0;
            changed = true;
        }
    } else {
        adaptive_good_streak = 0;
    }

    if (changed) {
        log(LogLevel.DEBUG, "Adaptive quality → " + Math.round(adaptive_factor * 100)
            + "% (lag " + lag.toFixed(2) + "s, fps " + fps + ")");
        settings.send_server_config();
        update_link_quality();
    }
}

// ── Connection lifecycle (auto-reconnect with exponential backoff) ──────────────
function connect() {
    reconnect_timer = null;
    set_conn_status(reconnect_attempts > 0 ? "reconnecting" : "connecting", reconnect_attempts > 0 ? "Reconnecting… (" + reconnect_attempts + ")" : "Connecting");
    update_link_quality();

    webSocket = new WebSocket(ws_url);
    webSocket.binaryType = "arraybuffer";

    if (!settings)
        settings = new Settings(webSocket);
    else
        settings.webSocket = webSocket;

    handlers_ready = false;
    handle_messages(webSocket, video_el, () => {
        // A passive display injects nothing, so keep the latency-critical path clean:
        // never attach pointer/keyboard listeners in display mode.
        if (!handlers_ready && !is_passive_display()) {
            new KeyboardHandler(webSocket);
            new PointerHandler(webSocket);
            handlers_ready = true;
        }
        set_conn_status("connected", "Connected");
    },
        (err) => alert(err),
        (window_names) => settings.onCapturableList(window_names)
    );

    webSocket.onopen = () => {
        reconnect_attempts = 0;
        is_connected = true;
        rtt_ms = null;
        set_conn_status("connected", "Connected");
        update_link_quality();
        start_ping();
        webSocket.send('"GetCapturableList"');
        if (!settings.video_enabled() || standby_active)
            webSocket.send('"PauseVideo"');
        settings.send_server_config();
    };
    webSocket.onclose = on_disconnect;
    webSocket.onerror = on_disconnect;
}

function on_disconnect() {
    // onerror is generally followed by onclose; only handle the first of the pair.
    if (reconnect_timer !== null)
        return;
    stop_ping();
    rtt_ms = null;
    is_connected = false;
    handlers_ready = false;
    update_link_quality();
    if (user_closed) {
        set_conn_status("disconnected", "Disconnected");
        return;
    }
    // Exponential backoff with jitter, capped at 30s.
    let delay = Math.min(30000, 500 * Math.pow(2, reconnect_attempts)) + Math.floor(Math.random() * 400);
    reconnect_attempts += 1;
    set_conn_status("reconnecting", "Reconnecting… (Attempt " + reconnect_attempts + ")");
    reconnect_timer = window.setTimeout(connect, delay);
}

function init() {
    check_apis();

    // Read the session role once (BUILD-SPEC D7). The PC passes it in the URL query.
    // NOTE: the query string is still forwarded to the WS url below verbatim — we only
    // READ the role param here for local branching, we do not strip it.
    let params = new URLSearchParams(window.location.search);
    let role_param = params.get("role");
    session_role = role_param === "display" ? "display" : "drawing";
    if (is_passive_display())
        document.body.classList.add("role-display");
    // Optional: pin this client to a specific monitor/capturable (e.g. the virtual display).
    forced_capturable = params.get("capturable");
    // Link type (BUILD-SPEC D5): the PC passes ?link=usb to pin adaptive quality off.
    usb_link = params.get("link") === "usb";

    init_slider_fills();

    let protocol = document.location.protocol == "https:" ? "wss://" : "ws://";
    ws_url = protocol + window.location.hostname + ":" +
        window.location.port + "/ws" + window.location.search;

    debug_overlay = document.getElementById("debug_overlay");
    video_el = document.getElementById("video") as HTMLVideoElement;
    let canvas = document.getElementById("canvas") as HTMLCanvasElement;

    video_el.oncontextmenu = function(event) {
        event.preventDefault();
        event.stopPropagation();
        return false;
    };
    canvas.oncontextmenu = function(event) {
        event.preventDefault();
        event.stopPropagation();
        return false;
    };

    let toggle_fullscreen_btn = document.getElementById("fullscreen") as HTMLButtonElement;

    if (document.exitFullscreen) {
        toggle_fullscreen_btn.onclick = () => {
            if (!document.fullscreenElement)
                document.body.requestFullscreen({ navigationUI: "hide" });
            else
                document.exitFullscreen();
        }
    } else {
        // if document.exitFullscreen is not present we are probably running on iOS/iPadOS.
        // As input is broken in fullscreen mode on these, do not offer fullscreen in the first
        // place.
        toggle_fullscreen_btn.parentElement.removeChild(toggle_fullscreen_btn);
    }

    window.onresize = () => {
        stretch_video();
        canvas.width = window.innerWidth * window.devicePixelRatio;
        canvas.height = window.innerHeight * window.devicePixelRatio;
        if (!settings) return;
        let [w, h] = calc_max_video_resolution(settings.scale_video_input.valueAsNumber);
        settings.scale_video_output.value = w + "x" + h;
        settings.send_server_config();
    }
    video_el.controls = false;
    video_el.disableRemotePlayback = true;
    video_el.onloadeddata = () => stretch_video();

    document.onvisibilitychange = () => {
        if (!is_connected) return;
        if (document.hidden) {
            webSocket.send('"PauseVideo"');
        } else if (settings.video_enabled() && !standby_active) {
            webSocket.send('"ResumeVideo"');
        }
    };
    window.onunload = () => {
        user_closed = true;
        stop_ping();
        if (webSocket) webSocket.close();
    };

    document.addEventListener("pointerdown", on_standby_activity, { passive: true });
    document.addEventListener("pointermove", on_standby_activity, { passive: true });
    document.addEventListener("keydown", on_standby_activity, { passive: true });
    document.addEventListener("touchstart", on_standby_activity, { passive: true });
    let standby_overlay = document.getElementById("standby_overlay");
    if (standby_overlay)
        standby_overlay.onclick = on_standby_activity;

    connect();
    frame_rate_stats();
    perf_init();
    reset_standby_timer();
}

// object-fit: fill; <-- this is unfortunately not supported on iOS, so we use the following
// workaround
function stretch_video() {
    let video = document.getElementById("video") as HTMLVideoElement;
    if (settings.stretched_video()) {
        video.style.transform = "scaleX(" + document.body.clientWidth / video.clientWidth + ") scaleY(" + document.body.clientHeight / video.clientHeight + ")";
    } else {
        let scale = Math.min(document.body.clientWidth / video.clientWidth, document.body.clientHeight / video.clientHeight);
        video.style.transform = "scale(" + scale + ")";
    }
}
