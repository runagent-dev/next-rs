// What /api/set changes. All bundles of one process share it.
export const state = (globalThis.state ??= {});
/** A page so large that writing its file takes a while. Each version says when it was made. */
export const props = () => ({ props: { at: `${Date.now()}` } });
export const Large = ({ at }) => <p>{`t=${at};`}{'x'.repeat(3_000_000)}{`end=${at};`}</p>;
