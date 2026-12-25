import type { ComponentChildren } from 'preact';
import { useEffect, useRef } from 'preact/hooks';
import type { Message } from '../types.ts';
import { MessageItem } from './MessageItem.tsx';
import { t } from '../i18n.ts';

const NEAR_BOTTOM_PX = 80;

export function MessageList({
  messages, groupId, hasMembers, summary, generating,
}: {
  messages: Message[];
  groupId: number;
  hasMembers: boolean;
  /** 总结区:和消息一起滚动,排在最前。 */
  summary: ComponentChildren;
  generating: boolean;
}) {
  const box = useRef<HTMLDivElement>(null);
  const stick = useRef(true);

  // 新消息到来:仅当用户本来就在底部附近才跟随滚动,不打断回看。
  useEffect(() => {
    const el = box.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [messages]);

  // 刚点完"总结":滚到顶部让用户看到结果,不然它在视线之外。
  const wasGenerating = useRef(generating);
  useEffect(() => {
    const el = box.current;
    if (el && wasGenerating.current && !generating) {
      el.scrollTop = 0;
      stick.current = false;
    }
    wasGenerating.current = generating;
  }, [generating]);

  return (
    <div
      class="gc-messages"
      ref={box}
      onScroll={() => {
        const el = box.current;
        if (el) stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < NEAR_BOTTOM_PX;
      }}
    >
      {summary}
      {messages.length === 0 ? (
        <div class="gc-empty-inline">
          {hasMembers
            ? t('messages.empty_with_members', 'Send a message and use @ to call on members.')
            : t(
                'messages.empty_no_members',
                'This group has no members yet; click "Add member" above first.',
              )}
        </div>
      ) : (
        messages.map((m) => (
          <MessageItem key={m.id} m={m} groupId={groupId} />
        ))
      )}
    </div>
  );
}
