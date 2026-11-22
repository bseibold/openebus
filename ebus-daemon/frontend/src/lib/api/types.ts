/** Short names for the types generated from the daemon's OpenAPI description. */
import type { components } from "./generated";

type S = components["schemas"];
export type CategoryInfo = S["CategoryInfo"];
export type ApiEvent = S["ApiEvent"];
export type CurrentValue = S["CurrentValue"];
export type DeviceValues = S["DeviceValues"];
export type Identity = S["Identity"];
export type Permission = S["Permission"];
export type PluginInfo = S["PluginInfo"];
export type Reading = S["Reading"];
export type SendRequest = S["SendRequest"];
export type SendResponse = S["SendResponse"];
export type Status = S["Status"];
export type TelegramInfo = S["TelegramInfo"];
export type ValueOut = S["ValueOut"];

/** Event types of the stream (`resync`: events were missed, reload). */
export const STREAM_EVENTS = ["telegram", "status", "resync"] as const;
