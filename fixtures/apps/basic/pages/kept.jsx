// Only `res.revalidate()` changes it.
export const getStaticProps = () => ({ props: { at: Date.now() } });

export default ({ at }) => <p>{`t=${at}`}</p>;
