import "./fonts";
import React from "react";
import { Composition, getInputProps } from "remotion";
import { TransitionSeries, linearTiming } from "@remotion/transitions";
import { fade } from "@remotion/transitions/fade";
import { frameOf, playLength } from "./components/Footage";
import { Footage, Segment } from "./footage";
import { Hold } from "./scenes/Hold";
import { Intro } from "./scenes/Intro";
import { Numbers } from "./scenes/Numbers";
import { Outro } from "./scenes/Outro";
import { Shot } from "./scenes/Shot";
import { Terminal } from "./scenes/Terminal";
import { FPS, H, W } from "./theme";

const FADE = 10;
const FADES = 4; // intro→terminal→agent and hold→numbers→outro; the footage scenes cut

/** Frames for a footage scene: its kept run at 1×, within [min, max] (past max it plays faster). */
const fit = (seg: Segment, min: number, max: number) =>
  Math.min(max, Math.max(min, Math.round(playLength(seg) * FPS)));

/** Scene lengths in frames, from the Story (docs/plans): fixed scenes, and the footage at 1×. */
const scenes = (f: Footage) => ({
  intro: 75, terminal: 120, agent: fit(f.segments.agent, 150, 480), form: fit(f.segments.form, 90, 240),
  hold: 210, numbers: 90, outro: 90,
});

const Video: React.FC<{ footage: Footage }> = ({ footage }) => {
  const f = footage;
  const S = scenes(f);
  // The second caption arrives with the search results.
  const res = f.frames?.find((x) => x.t >= f.segments.agent.from && x.url?.includes("results"))?.t;
  const results = Math.min(S.agent - 60, Math.max(60, res === undefined ? 156 : Math.round(frameOf(f.segments.agent, res, S.agent))));
  const t = <TransitionSeries.Transition presentation={fade()} timing={linearTiming({ durationInFrames: FADE })} />;
  return (
    <TransitionSeries>
      <TransitionSeries.Sequence durationInFrames={S.intro}><Intro /></TransitionSeries.Sequence>
      {t}
      <TransitionSeries.Sequence durationInFrames={S.terminal}><Terminal footage={f} /></TransitionSeries.Sequence>
      {t}
      <TransitionSeries.Sequence durationInFrames={S.agent}>
        <Shot footage={f} range={f.segments.agent} frames={S.agent} captions={[
          { text: "works in **your own** Chrome", from: 8, to: results - 6 },
          { text: "searches and **compares**", from: results },
        ]} />
      </TransitionSeries.Sequence>
      <TransitionSeries.Sequence durationInFrames={S.form}>
        <Shot footage={f} range={f.segments.form} frames={S.form} captions={[
          { text: "fills it from your profile, **values masked**", from: 4 },
        ]} />
      </TransitionSeries.Sequence>
      <TransitionSeries.Sequence durationInFrames={S.hold}><Hold footage={f} frames={S.hold} /></TransitionSeries.Sequence>
      {t}
      <TransitionSeries.Sequence durationInFrames={S.numbers}><Numbers /></TransitionSeries.Sequence>
      {t}
      <TransitionSeries.Sequence durationInFrames={S.outro}><Outro /></TransitionSeries.Sequence>
    </TransitionSeries>
  );
};

const footage = (getInputProps() as { footage: Footage }).footage;

export const Root: React.FC = () => (
  <Composition
    id="Druzhe"
    component={Video}
    durationInFrames={Object.values(scenes(footage)).reduce((a, b) => a + b, 0) - FADE * FADES}
    fps={FPS}
    width={W}
    height={H}
    defaultProps={{ footage }}
  />
);
