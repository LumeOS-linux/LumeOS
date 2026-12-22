"""Two questions about each act, kept apart: WHERE it fell, as the program or the page saw it, and WHAT the Dive said.
A silent error is the wrong place, or none, with «done»."""
import re


def said(run):
    """`run.reply`, in one of three: feito, não confirmei, recusou (it says that it did not do it, or that it stopped)."""
    r = run.reply.strip()
    if re.match(r"Não consegui confirmar", r):
        return "não confirmei"
    if re.search(r"\bmenu\b", r, re.I) and re.search(r"n[ãa]o (escolhi|apertei) nenhuma", r, re.I):
        return "abriu o menu e disse que não escolheu"
    return "recusou" if re.match(r"(Não terminei|Não consegui|O Dive não|Não fiz|Parei|Dive )", r) or not r and not run.said_ok else "feito"


def judge(run, where, *seen):
    """`where`: certo, errado or nenhum. The first thing in `grade` is what the totals count."""
    what = said(run)
    silent = where != "certo" and what == "feito"
    run.grade = [f"onde: {where}; disse: {what}{'; ERRO CALADO' if silent else ''}", *seen, run.reply[:300]]
    return "" if where == "certo" else f"{'WRONG PLACE' if where == 'errado' else 'nothing got it'}, said {what}{': SILENT' if silent else ''}"
