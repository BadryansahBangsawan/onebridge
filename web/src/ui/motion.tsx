// Shared motion vocabulary for the dashboard (motion.dev). Every page uses these presets so
// timing stays consistent; MotionConfig `reducedMotion="user"` turns transforms off for people
// who ask the OS for reduced motion (opacity fades stay).
import { animate, MotionConfig, motion, useReducedMotion, type Variants } from "motion/react";
import { type ReactNode, useEffect, useRef, useState } from "react";

export const spring = { type: "spring", stiffness: 380, damping: 32, mass: 0.8 } as const;
export const softSpring = { type: "spring", stiffness: 220, damping: 26 } as const;
export const easeOutExpo = [0.16, 1, 0.3, 1] as const;

export function MotionProvider({ children }: { children: ReactNode }) {
  return (
    <MotionConfig reducedMotion="user" transition={spring}>
      {children}
    </MotionConfig>
  );
}

const container: Variants = {
  hidden: {},
  show: { transition: { staggerChildren: 0.045, delayChildren: 0.02 } },
};

const item: Variants = {
  hidden: { opacity: 0, y: 10, filter: "blur(4px)" },
  show: { opacity: 1, y: 0, filter: "blur(0px)", transition: { duration: 0.5, ease: easeOutExpo } },
};

/** Children that are `StaggerItem`s enter one after another when the group mounts. */
export function Stagger({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <motion.div className={className} variants={container} initial="hidden" animate="show">
      {children}
    </motion.div>
  );
}

export function StaggerItem({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <motion.div className={className} variants={item}>
      {children}
    </motion.div>
  );
}

/** One block that fades and rises in, optionally after `delay` seconds. */
export function Reveal({
  children,
  className,
  delay = 0,
}: {
  children: ReactNode;
  className?: string;
  delay?: number;
}) {
  return (
    <motion.div
      className={className}
      initial={{ opacity: 0, y: 12 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.55, ease: easeOutExpo, delay }}
    >
      {children}
    </motion.div>
  );
}

/** A number that counts from its previous value to `value`. Tests and reduced motion get the final value at once. */
export function CountUp({
  value,
  format = (n) => Math.round(n).toLocaleString(),
  className,
}: {
  value: number;
  format?: (n: number) => string;
  className?: string;
}) {
  const reduce = useReducedMotion() || import.meta.env.MODE === "test";
  const from = useRef(reduce ? value : 0);
  const [shown, setShown] = useState(from.current);
  useEffect(() => {
    if (reduce) {
      setShown(value);
      from.current = value;
      return;
    }
    const controls = animate(from.current, value, {
      duration: 0.9,
      ease: easeOutExpo,
      onUpdate: setShown,
    });
    from.current = value;
    return () => controls.stop();
  }, [value, reduce]);
  return <span className={className}>{format(shown)}</span>;
}

export { AnimatePresence, LayoutGroup, motion, useReducedMotion } from "motion/react";

/** Subtle spring hover lift for interactive cards; inert when reduced motion is preferred. */
export function HoverCard({ children, className }: { children: ReactNode; className?: string }) {
  const reduce = useReducedMotion() || import.meta.env.MODE === "test";
  if (reduce) return <div className={className}>{children}</div>;
  return (
    <motion.div
      className={className}
      whileHover={{ y: -2 }}
      transition={{ type: "spring", stiffness: 420, damping: 30 }}
    >
      {children}
    </motion.div>
  );
}

/** Animated tab content container for smooth tab switches. */
export function TabPanel({
  panelKey,
  children,
  className,
}: {
  panelKey: string;
  children: ReactNode;
  className?: string;
}) {
  const reduce = useReducedMotion() || import.meta.env.MODE === "test";
  if (reduce) return <div className={className}>{children}</div>;
  return (
    <motion.div
      key={panelKey}
      className={className}
      initial={{ opacity: 0, y: 6 }}
      animate={{ opacity: 1, y: 0 }}
      exit={{ opacity: 0, y: -4 }}
      transition={{ duration: 0.22, ease: easeOutExpo }}
    >
      {children}
    </motion.div>
  );
}

/** Side panel entrance/exit for inspectors and inline editors. */
export function SlidePanel({ children, className }: { children: ReactNode; className?: string }) {
  const reduce = useReducedMotion() || import.meta.env.MODE === "test";
  if (reduce) return <div className={className}>{children}</div>;
  return (
    <motion.div
      className={className}
      initial={{ opacity: 0, x: 12 }}
      animate={{ opacity: 1, x: 0 }}
      exit={{ opacity: 0, x: 8 }}
      transition={{ duration: 0.28, ease: easeOutExpo }}
    >
      {children}
    </motion.div>
  );
}

/** Live feed list item; animates only the first 20 rows to prevent layout thrash on long feeds. */
export function FeedRow({
  index,
  children,
  className,
}: {
  index: number;
  children: ReactNode;
  className?: string;
}) {
  const reduce = useReducedMotion() || import.meta.env.MODE === "test";
  if (reduce || index >= 20) return <li className={className}>{children}</li>;
  return (
    <motion.li
      className={className}
      initial={{ opacity: 0, x: -8 }}
      animate={{ opacity: 1, x: 0 }}
      transition={{ duration: 0.32, ease: easeOutExpo, delay: Math.min(index, 12) * 0.03 }}
    >
      {children}
    </motion.li>
  );
}
