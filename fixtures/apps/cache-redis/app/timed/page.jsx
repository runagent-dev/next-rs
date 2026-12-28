export const revalidate = 3600;

export default () => <p>{`page=${Date.now()};`}</p>;
