// The build makes one path of it, and the name of the parameter is not a name in JavaScript.
export const getStaticPaths = () => ({ paths: ['/kept/a'], fallback: 'blocking' });
export const getStaticProps = ({ params }) => ({ props: { id: params['post-id'] }, revalidate: 3600 });

export default ({ id }) => <p>kept {id}</p>;
