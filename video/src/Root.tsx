import "./fonts";
import React from "react";
import { Composition, getInputProps } from "remotion";
import { TransitionSeries, linearTiming } from "@remotion/transitions";
import { fade } from "@remotion/transitions/fade";
import { Footage } from "./footage";
import { Hold } from "./scenes/Hold";
import { Intro } from "./scenes/Intro";
import { Numbers } from "./scenes/Numbers";
import { Outro } from "./scenes/Outro";
import { Shot } from "./scenes/Shot";
import { Terminal } from "./scenes/Terminal";
import { FPS, H, W } from "./theme";

// Scene lengths in frames, from the Story (docs/plans: 2.5 + 4 + 10 + 5 + 7 + 3 + 3 s).
const S = { intro: 75, terminal: 120, agent: 300, form: 150, hold: 210, numbers: 90, outro: 90 };
const FADE = 10;
const FADES = 4; // intro→terminal→agent and hold→numbers→outro; the footage scenes cut
const DURATION = Object.values(S).reduce((a, b) => a + b, 0) - FADE * FADES;

const Video: React.FC<{ footage: Footage }> = ({ footage }) => {
  const f = footage;
  const t = <TransitionSeries.Transition presentation={fade()} timing={linearTiming({ durationInFrames: FADE })} />;
  return (
    <TransitionSeries>
      <TransitionSeries.Sequence durationInFrames={S.intro}><Intro /></TransitionSeries.Sequence>
      {t}
      <TransitionSeries.Sequence durationInFrames={S.terminal}><Terminal footage={f} /></TransitionSeries.Sequence>
      {t}
      <TransitionSeries.Sequence durationInFrames={S.agent}>
        <Shot footage={f} range={f.segments.agent} frames={S.agent} wide captions={[
          { text: "works in **your own** Chrome", from: 8, to: 150 },
          { text: "searches, filters, **compares**", from: 156 },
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

export const Root: React.FC = () => (
  <Composition
    id="Druzhe"
    component={Video}
    durationInFrames={DURATION}
    fps={FPS}
    width={W}
    height={H}
    defaultProps={{ footage: (getInputProps() as { footage: Footage }).footage }}
  />
);
