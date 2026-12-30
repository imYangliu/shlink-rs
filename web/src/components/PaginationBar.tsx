import type { Pagination } from '../api/types';

interface PaginationBarProps {
  pagination: Pagination | null;
  onPageChange: (page: number) => void;
}

export function PaginationBar({ pagination, onPageChange }: PaginationBarProps) {
  if (!pagination || pagination.totalItems === 0) return null;

  const { currentPage, pagesCount, totalItems, itemsInCurrentPage, itemsPerPage } = pagination;
  const start = itemsPerPage > 0 ? (currentPage - 1) * itemsPerPage + 1 : 1;
  const end = start + itemsInCurrentPage - 1;

  return (
    <div className="pagination-bar">
      <span className="muted-text">
        Showing <strong>{start}</strong>–<strong>{end}</strong> of <strong>{totalItems}</strong>
      </span>
      <div className="pagination-controls">
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          disabled={currentPage <= 1}
          onClick={() => onPageChange(1)}
        >
          First
        </button>
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          disabled={currentPage <= 1}
          onClick={() => onPageChange(currentPage - 1)}
        >
          Prev
        </button>
        <span className="pagination-page">
          Page {currentPage} of {Math.max(pagesCount, 1)}
        </span>
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          disabled={currentPage >= pagesCount}
          onClick={() => onPageChange(currentPage + 1)}
        >
          Next
        </button>
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          disabled={currentPage >= pagesCount}
          onClick={() => onPageChange(pagesCount)}
        >
          Last
        </button>
      </div>
    </div>
  );
}
