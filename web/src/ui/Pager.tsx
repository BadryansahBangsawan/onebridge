import { ChevronLeft, ChevronRight } from "lucide-react";

/** Compact Showing X–Y of Z footer pager matching Accounts, Models, and Logs in v2. */
export function Pager({
  page,
  pages,
  total,
  pageSize,
  onPage,
  leading,
}: {
  page: number;
  pages: number;
  total: number;
  pageSize: number;
  onPage: (next: number) => void;
  leading?: React.ReactNode;
}) {
  const from = total === 0 ? 0 : (page - 1) * pageSize + 1;
  const to = Math.min(total, page * pageSize);

  return (
    <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
      <div className="text-[12.5px] text-fg-3 num">
        {leading ?? (
          <>
            Showing {from}–{to} of {total}
          </>
        )}
      </div>
      {pages > 1 && (
        <div className="flex items-center gap-1.5">
          <button
            type="button"
            onClick={() => onPage(Math.max(1, page - 1))}
            disabled={page <= 1}
            aria-label="Previous page"
            className="grid size-8 place-items-center rounded-[10px] border border-line bg-panel text-fg-2 transition-colors hover:border-line-2 hover:text-fg disabled:cursor-not-allowed disabled:opacity-40"
          >
            <ChevronLeft size={15} />
          </button>
          <button
            type="button"
            onClick={() => onPage(Math.min(pages, page + 1))}
            disabled={page >= pages}
            aria-label="Next page"
            className="grid size-8 place-items-center rounded-[10px] border border-line bg-panel text-fg-2 transition-colors hover:border-line-2 hover:text-fg disabled:cursor-not-allowed disabled:opacity-40"
          >
            <ChevronRight size={15} />
          </button>
        </div>
      )}
    </div>
  );
}
