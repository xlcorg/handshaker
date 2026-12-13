/** Decorative bars. The surrounding title bar or history row supplies the label. */
export function AgentMark({ active = false }: { active?: boolean }) {
  return (
    <span aria-hidden="true" className="hs-agent-mark" data-active={active}>
      <span />
      <span />
      <span />
    </span>
  );
}
