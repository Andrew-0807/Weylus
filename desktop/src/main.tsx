/* @refresh reload */
import { render } from "solid-js/web";
import App from "./App";
import "./styles.css";

const mount = () => render(() => <App />, document.getElementById("root")!);

// Outside Tauri (a plain browser on the dev server) there is no backend: load the preview mock.
if (import.meta.env.DEV && !("__TAURI_INTERNALS__" in window)) import("./dev-mock").then(mount);
else mount();
