import {
  Boxes,
  ChartSpline,
  LayoutGrid,
  type LucideIcon,
  Plug,
  ScrollText,
  Settings2,
  Users,
} from "lucide-react";

export interface NavItem {
  to: "/" | "/logs" | "/usage" | "/providers" | "/accounts" | "/models" | "/settings";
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
    section: "Manage",
    items: [
      { to: "/providers", label: "Providers", icon: Plug },
      { to: "/accounts", label: "Accounts", icon: Users },
      { to: "/models", label: "Models", icon: Boxes },
    ],
  },
  { section: "System", items: [{ to: "/settings", label: "Settings", icon: Settings2 }] },
];
