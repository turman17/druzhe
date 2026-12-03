// The footage folder scenes 3-5 are built from. The capture step (scripts/demo/capture.sh) writes
// it as <dir>/manifest.json plus the files it names; scripts/placeholder.mjs writes a stand-in.
// Times are seconds from the start of the run; positions are page CSS px in the captured viewport.

export type Range = { from: number; to: number };
export type Point = { x: number; y: number };
export type Rect = Point & { w: number; h: number };

export type Footage = {
  /** Where it came from, for the record. */
  source?: string;
  /** Captured viewport in CSS px; frames or the video are this size. */
  width: number;
  height: number;
  /** Screencast frames in time order: `file` relative to the folder, `t` when it was painted. */
  frames?: { file: string; t: number }[];
  /** Or one MP4 whose time 0 is the run start; the render script extracts its frames. */
  video?: string;
  /** The terminal scene: the request typed into the host and the MCP tool calls, as logged. */
  host?: string;
  prompt: string;
  tools: { t: number; name: string; args: Record<string, unknown>; result?: string }[];
  /** Source time played by each scene, stretched or squeezed to fit it. */
  segments: { agent: Range; form: Range; hold: Range; confirmed: Range };
  /** Where the camera eases to, and when: the cursor targets. `zoom` defaults to 1.5. */
  focus: (Point & { t: number; zoom?: number })[];
  /** The held click: when and where, and the side panel captured at that moment. */
  hold: Point & {
    t: number;
    panel: {
      /** PNG of the panel, any pixel ratio; `width`/`height` are its CSS size. */
      file: string;
      width: number;
      height: number;
      /** The "Will send" preview the camera zooms to, and the Approve button's center. */
      preview: Rect;
      approve: Point;
    };
  };
};

/** Folder the render script copies the footage into, under the public dir. */
export const FOOTAGE_DIR = "footage";
