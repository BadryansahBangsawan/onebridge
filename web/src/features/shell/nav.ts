import {
  Boxes,
  ChartSpline,
  GitBranch,
  LayoutGrid,
  type LucideIcon,
  Plug,
  ScrollText,
  Settings2,
  Users,
} from "lucide-react";

export interface NavItem {
  to: "/" | "/logs" | "/usage" | "/providers" | "/accounts" | "/routing" | "/models" | "/settings";
  label: string;
  icon: LucideIcon;
}

export const NAV: { section: string; items: NavItem[] }[] = [
  {
    section: "Monitor",
    items: [
      { to: "/", label: "Overview", icon: LayoutGrid },
      { to: "/logs", label: "Logs", icon: ScrollText },
      { to: "/usage", label: "Usage", icon: ChartSpline },
    ],
  },
  {
    section: "Configure",
    items: [
      { to: "/providers", label: "Providers", icon: Plug },
      { to: "/accounts", label: "Accounts", icon: Users },
      { to: "/routing", label: "Routing", icon: GitBranch },
      { to: "/models", label: "Models", icon: Boxes },
    ],
  },
  { section: "System", items: [{ to: "/settings", label: "Settings", icon: Settings2 }] },
];
