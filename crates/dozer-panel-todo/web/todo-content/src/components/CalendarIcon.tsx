/** Lucide `calendar` / `calendar-check`(https://lucide.dev/icons/calendar-check):选了日期时带勾。 */
export function CalendarIcon({ hasDate }: { hasDate: boolean }) {
  return (
    <svg
      class={hasDate ? 'calendar-icon has-date' : 'calendar-icon'}
      aria-hidden="true"
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="2"
      stroke-linecap="round"
      stroke-linejoin="round"
    >
      <path d="M8 2v4" />
      <path d="M16 2v4" />
      <rect width="18" height="18" x="3" y="4" rx="2" />
      <path d="M3 10h18" />
      {hasDate ? <path d="m9 16 2 2 4-4" /> : null}
    </svg>
  );
}
