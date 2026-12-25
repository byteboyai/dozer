import type { Member } from '../types.ts';
import { t } from '../i18n.ts';
import { AGENT_ICONS, ICONS } from '../agentIcons.ts';

function PencilIcon() {
  return (
    <svg
      aria-hidden="true"
      width="12"
      height="12"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="2"
      stroke-linecap="round"
      stroke-linejoin="round"
    >
      <path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z" />
      <path d="m15 5 4 4" />
    </svg>
  );
}

export function MemberBar({
  members, turnTaking, onAdd, onEdit, onInsert, onToggleTurnTaking,
}: {
  members: Member[];
  turnTaking: boolean;
  onAdd: () => void;
  onEdit: (m: Member) => void;
  onInsert: (m: Member) => void;
  onToggleTurnTaking: (enabled: boolean) => void;
}) {
  return (
    <div class="gc-memberbar">
      {members.map((m) => (
        <span class="gc-chip gc-chip-member" style={{ '--accent': m.agent_color }} key={m.id}>
          <button
            type="button"
            class="gc-chip-main"
            title={m.role_prompt || t('member_bar.no_role', 'No role set')}
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => onInsert(m)}
          >
            <span
              class="gc-chip-icon"
              aria-hidden="true"
              dangerouslySetInnerHTML={{ __html: AGENT_ICONS[m.agent] || ICONS.bot }}
            />
            @{m.handle}
          </button>
          <button
            type="button"
            class="gc-chip-edit"
            aria-label={t('member_bar.edit', 'Edit member')}
            title={t('member_bar.edit', 'Edit member')}
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => onEdit(m)}
          >
            <PencilIcon />
          </button>
        </span>
      ))}
      <button type="button" class="gc-chip gc-chip-add" onClick={onAdd}>
        {t('member_bar.add', '＋ Add member')}
      </button>
      <label class="gc-turn-taking">
        <input
          type="checkbox"
          checked={turnTaking}
          onChange={(e) => onToggleTurnTaking(e.currentTarget.checked)}
        />
        <span>{t('member_bar.turn_taking', 'Take turns')}</span>
      </label>
    </div>
  );
}
