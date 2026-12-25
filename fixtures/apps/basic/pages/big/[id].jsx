// So large that writing its file takes a while. Only `res.revalidate()` changes it.
export const getStaticPaths = () => ({ paths: ['1', '2', '3', '4', '5'].map((id) => ({ params: { id } })), fallback: false });
export const getStaticProps = () => ({ props: { at: Date.now() } });

export default ({ at }) => <p>{`t=${at}`}{'x'.repeat(3_000_000)}{`end=${at}`}</p>;
