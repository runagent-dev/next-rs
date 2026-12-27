export const getStaticPaths = () => ({ paths: ['/old/1'], fallback: 'blocking' });
export const getStaticProps = ({ params }) => ({ props: { id: params.id } });

export default function Page({ id }) {
  return <p>old {id}</p>;
}
