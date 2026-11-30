// Clickiee's paper-plane mark. The geometry matches src/assets/paper-plane.svg
// and the system cursor drawn in src-tauri/src/platform/win/cursor_shapes.rs.

export function PaperPlane({ size = 18, className }: { size?: number; className?: string }) {
  return <svg className={className} width={size} height={size} viewBox="0 0 32 32" aria-hidden="true">
    <polygon points="2,2 29,11 15,15 11,29" fill="var(--plane-fill, #a7efc4)" />
    <polygon points="2,2 15,15 11,29" fill="var(--plane-shade, #62c193)" />
    <polyline points="2,2 15,15" fill="none" stroke="var(--plane-crease, #1e3a2e)" strokeWidth="1.1" strokeLinecap="round" />
    <polygon points="2,2 29,11 15,15 11,29" fill="none" stroke="var(--plane-ink, #101815)" strokeWidth="1.6" strokeLinejoin="round" />
  </svg>;
}
