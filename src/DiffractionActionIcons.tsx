import { createLucideIcon } from "lucide-react";

/** Offset diffraction traces for the compact Waterfall action. */
export const WaterfallIcon = createLucideIcon("Waterfall", [
  ["path", { d: "M3 7h4l2-4 2 4h10", key: "top" }],
  ["path", { d: "M3 13h7l2-4 2 4h7", key: "middle" }],
  ["path", { d: "M3 19h10l2-4 2 4h4", key: "bottom" }],
]);

/** One background glyph for both overlay selection and pattern capture. */
export const PatternBackgroundIcon = createLucideIcon("PatternBackground", [
  ["path", { d: "M3 15h4l3-9 4 9h7", key: "pattern" }],
  ["path", { d: "M3 20h18", stroke: "#e77777", key: "background" }],
]);

/** Glassure damped PDF oscillation mark for sending patterns to Glassure. */
export const GlassureActionIcon = createLucideIcon("GlassureAction", [
  [
    "path",
    {
      d: "M2.5 19.5c1.8 0 2.6-1.5 3.3-6.5.5-3.8.9-8 1.6-8s1.1 4.2 1.6 8c.6 4.5 1.3 6 2.5 6s1.8-2.2 2.5-5.8c.5-2.5 1-3.2 1.6-3.2.7 0 1.2 1.2 1.8 3.2.7 2.2 1.5 3.3 4.1 2.6",
      key: "pdf-curve",
    },
  ],
]);
