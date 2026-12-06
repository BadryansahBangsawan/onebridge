import type { ReactNode } from "react";
import { Page } from "./Page";
import { PageHeader } from "./PageHeader";
import { Empty } from "./States";

export function EmptyPage({
  title,
  icon,
  heading,
  children,
  action,
}: {
  title: string;
  icon: ReactNode;
  heading: string;
  children: ReactNode;
  action?: ReactNode;
}) {
  return (
    <Page>
      <PageHeader title={title} />
      <section className="panel">
        <Empty icon={icon} title={heading} action={action}>
          {children}
        </Empty>
      </section>
    </Page>
  );
}
