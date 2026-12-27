import { useRouter } from "next/router";
import Link from "next/link";
const Show = (props) => {
  const { locale, locales, defaultLocale, domainLocales, isLocaleDomain, asPath, pathname, query } = useRouter();
  return <main><pre>{JSON.stringify({ locale, locales, defaultLocale, domainLocales, isLocaleDomain, asPath, pathname, query, props })}</pre><Link href="/about">about</Link><Link href="/about" locale="fr">fr</Link></main>;
};
export default Show;
const of = ({ locale = null, locales = null, defaultLocale = null, params = null }) => ({ locale, locales, defaultLocale, params });
export const getServerSideProps = (context) => {
  if (context.query.boom) throw new Error('boom');
  if (context.query.gone) return { notFound: true };
  if (context.query.move) return { redirect: { destination: context.query.move, permanent: false } };
  return { props: { ...of(context), url: context.req.url, resolved: context.resolvedUrl, query: context.query } };
};
