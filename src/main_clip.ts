import "./styles.css";
import { mount } from "svelte";
import AppClip from "./AppClip.svelte";

mount(AppClip, { target: document.getElementById("app")! });
