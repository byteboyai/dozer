/** Lucide `chevron-down`(https://lucide.dev/icons/chevron-down),描边随文字色。 */
export function ChevronDown({ up = false }: { up?: boolean } = {}) {
  return (
    <svg
      class="chevron"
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
      <path d={up ? 'm18 15-6-6-6 6' : 'm6 9 6 6 6-6'} />
    </svg>
  );
}
