#!/usr/bin/env python3
"""Gera arquivos de exemplo para testar os insights rápidos.

Cada arquivo imita um tipo de planilha do mundo real e traz os defeitos que
costumam vir junto: nomes escritos de vários jeitos, "N/A" no lugar de vazio,
linha de TOTAL no fim, cabeçalho que não está na primeira linha, números em
formato brasileiro e americano, datas misturadas, valores-sentinela como -999,
códigos com zero à esquerda, Windows-1252, linhas duplicadas.

    python3 scripts/make_insight_samples.py            # escreve em samples/insights
    python3 scripts/make_insight_samples.py outra/pasta

Só usa a biblioteca padrão. Sempre gera os mesmos arquivos (semente fixa).
"""

import csv
import datetime as dt
import os
import random
import sys
import uuid
import zipfile
from xml.sax.saxutils import escape

OUT = sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.path.dirname(__file__), "..", "samples", "insights")
R = random.Random(42)

FIRST = ["Ana", "Bruno", "Carla", "Daniel", "Eduarda", "Felipe", "Gabriela", "Henrique", "Isabela", "João",
         "Juliana", "Lucas", "Mariana", "Mateus", "Natália", "Otávio", "Paula", "Rafael", "Sofia", "Thiago",
         "Vitória", "José Antônio", "Inês", "Letícia", "Caio", "Fernanda", "Gustavo", "Larissa", "Pedro", "Bianca"]
LAST = ["Silva", "Souza", "Oliveira", "Santos", "Pereira", "Lima", "Carvalho", "Ferreira", "Rodrigues", "Almeida",
        "Costa", "Gomes", "Martins", "Araújo", "Melo", "Barbosa", "Ribeiro", "Rocha", "Dias", "Magalhães", "Leão"]


def name():
    return "%s %s" % (R.choice(FIRST), R.choice(LAST))


def weighted(pairs):
    total = sum(w for _, w in pairs)
    x = R.uniform(0, total)
    for v, w in pairs:
        x -= w
        if x <= 0:
            return v
    return pairs[-1][0]


def group(int_str, sep):
    out = []
    while len(int_str) > 3:
        out.insert(0, int_str[-3:])
        int_str = int_str[:-3]
    out.insert(0, int_str)
    return sep.join(out)


def br(x, dec=2, thousands=True):
    """1234.5 -> '1.234,50'"""
    neg = x < 0
    s = "%.*f" % (dec, abs(x))
    i, _, f = s.partition(".")
    i = group(i, ".") if thousands else i
    out = i + ("," + f if dec else "")
    return "-" + out if neg else out


def us(x, dec=2, thousands=True):
    neg = x < 0
    s = "%.*f" % (dec, abs(x))
    i, _, f = s.partition(".")
    i = group(i, ",") if thousands else i
    out = i + ("." + f if dec else "")
    return "-" + out if neg else out


def write_csv(fname, header, rows, delim=",", encoding="utf-8", lineterm="\n", bom=False, pre=None, post=None):
    path = os.path.join(OUT, fname)
    enc = "utf-8-sig" if bom else encoding
    with open(path, "w", newline="", encoding=enc, errors="replace") as f:
        w = csv.writer(f, delimiter=delim, lineterminator=lineterm)
        for line in pre or []:
            w.writerow(line)
        if header:
            w.writerow(header)
        for r in rows:
            w.writerow(r)
        for line in post or []:
            w.writerow(line)
    return path


def rand_date(a, b):
    return a + dt.timedelta(days=R.randrange((b - a).days + 1))


def rand_dt(a, b):
    secs = int((b - a).total_seconds())
    return a + dt.timedelta(seconds=R.randrange(secs))


def cpf():
    n = [R.randrange(10) for _ in range(9)]
    for k in (10, 11):
        s = sum(d * w for d, w in zip(n, range(k, 1, -1)))
        n.append((s * 10 % 11) % 10)
    return "".join(map(str, n))


def fmt_cpf(c):
    return "%s.%s.%s-%s" % (c[:3], c[3:6], c[6:9], c[9:])


# ---------------------------------------------------------------- imóveis

CITIES = [("São Paulo", 38), ("Campinas", 16), ("Santos", 11), ("São José dos Campos", 10), ("Sorocaba", 8),
          ("Ribeirão Preto", 7), ("Jundiaí", 3), ("Piracicaba", 2), ("Bauru", 2), ("Guarujá", 1.5), ("Taubaté", 1.5)]
MEDIAN_M2 = {"São Paulo": 11200, "Santos": 9300, "Campinas": 7100, "São José dos Campos": 6800, "Sorocaba": 5200,
             "Ribeirão Preto": 5600, "Jundiaí": 7400, "Piracicaba": 5000, "Bauru": 4300, "Guarujá": 8100, "Taubaté": 4500}
BAIRROS = ["Centro", "Jardim América", "Vila Nova", "Jd. Europa", "Boa Vista", "Santa Cecília", "Moema", "Pinheiros",
           "Gonzaga", "Cambuí", "Taquaral", "Urbanova", "Campolim", "Jardim Botânico", "Vila Mariana", "Tatuapé"]


def city_variant(c):
    roll = R.random()
    if roll < 0.04:
        return c.upper()
    if roll < 0.07:
        return c.lower()
    if roll < 0.10:
        return c.replace("ã", "a").replace("é", "e").replace("ó", "o").replace("í", "i")
    if roll < 0.12:
        return c + " "
    return c


def imoveis(n=5000):
    tipos = [("Apartamento", 64), ("Casa", 24), ("Terreno", 7), ("Sala comercial", 3), ("Cobertura", 2)]
    rows = []
    start = dt.date(2025, 12, 1)
    for i in range(n):
        tipo = weighted(tipos)
        cidade = weighted(CITIES)
        if tipo == "Terreno":
            quartos, area = 0, R.choice([250, 300, 360, 450, 600, 1000])
        elif tipo == "Sala comercial":
            quartos, area = 0, R.randint(25, 120)
        else:
            quartos = weighted([(1, 13), (2, 40), (3, 31), (4, 12), (5, 3)])
            area = int(R.gauss(35 + quartos * 28, 12) * (1.8 if tipo == "Casa" else 1))
            area = max(area, 22)
        m2 = MEDIAN_M2[cidade] * R.lognormvariate(0, 0.28) * (0.45 if tipo == "Terreno" else 1)
        preco = round(area * m2, -3)
        condo = "" if tipo in ("Casa", "Terreno") else br(round(area * R.uniform(9, 16), -1), 0)
        d = rand_date(start, dt.date(2026, 11, 12))
        data = d.strftime("%d/%m/%Y") if R.random() > 0.08 else d.isoformat()
        fin = weighted([("Sim", 60), ("Não", 25), ("S", 5), ("N", 3), ("", 7)])
        preco_s = "R$ " + br(preco) if R.random() < 0.7 else br(preco, 0)
        if R.random() < 0.006:
            preco_s = "Consulte"
        elif R.random() < 0.006:
            preco_s = "0"
        elif R.random() < 0.002:
            preco_s = br(preco * 1000, 0)  # zeros a mais
        area_s = str(area) if R.random() > 0.05 else "%d m²" % area
        quartos_s = str(quartos) if R.random() > 0.02 else "%d quartos" % quartos
        bairro = R.choice(BAIRROS) if R.random() > 0.03 else R.choice(["N/A", "-", ""])
        rows.append([10231 + i, tipo, city_variant(cidade), bairro, quartos_s, area_s, preco_s, condo, data, fin])
    # anúncios repetidos (mesmo imóvel exportado duas vezes)
    for _ in range(40):
        rows.insert(R.randrange(len(rows)), list(R.choice(rows)))
    header = ["id", "tipo", "cidade", "bairro", "quartos", "area_m2", "preco", "condominio", "data_anuncio",
              "aceita_financiamento"]
    write_csv("imoveis_sp.csv", header, rows, delim=";")
    return rows


def imoveis_sem_cabecalho(rows):
    write_csv("imoveis_sem_cabecalho.csv", None, rows[:1500], delim=";")


# ---------------------------------------------------------------- vendas

PRODUTOS = [("Notebook 14\"", "Informática", 3899.0), ("Mouse sem fio", "Informática", 89.9),
            ("Teclado mecânico", "Informática", 349.0), ("Monitor 27\"", "Informática", 1499.0),
            ("Cadeira ergonômica", "Móveis", 1290.0), ("Mesa de escritório", "Móveis", 890.0),
            ("Fone bluetooth", "Áudio", 249.9), ("Caixa de som", "Áudio", 399.0), ("Webcam HD", "Informática", 219.0),
            ("Luminária LED", "Casa", 129.9), ("Garrafa térmica", "Casa", 79.9), ("Mochila", "Acessórios", 199.0)]
VENDEDORES = ["Carla Mendes", "Rafael Torres", "Juliana Prado", "Bruno Siqueira", "Patrícia Nunes"]


def vendas(n=8000):
    typo = random.Random(99)  # à parte, para não mudar os outros arquivos
    rows = []
    total_geral = 0.0
    a, b = dt.datetime(2025, 1, 2, 8), dt.datetime(2026, 11, 30, 20)
    for i in range(n):
        prod, cat, preco = R.choice(PRODUTOS)
        qtd = weighted([(1, 60), (2, 20), (3, 8), (4, 4), (5, 3), (10, 2), (20, 1)])
        if R.random() < 0.025:
            qtd = -qtd  # devolução
        desc = weighted([(0, 70), (5, 15), (10, 10), (15, 4), (30, 1)])
        total = round(qtd * preco * (1 - desc / 100.0), 2)
        if typo.random() < 0.006:
            total = round(qtd * preco, 2) if desc else round(total * 10, 2)  # esqueceu o desconto / vírgula no lugar errado
        total_geral += total
        vend = R.choice(VENDEDORES)
        r = R.random()
        if r < 0.05:
            vend = vend.upper()
        elif r < 0.08:
            vend = vend.split()[0]
        when = rand_dt(a, b)
        # vendas crescem em novembro (Black Friday)
        if R.random() < 0.08:
            when = rand_dt(dt.datetime(2025, 11, 20), dt.datetime(2025, 11, 30, 22))
        rows.append(["PV-%06d" % (50000 + i), when.strftime("%Y-%m-%d %H:%M:%S"), name(), vend, prod, cat, qtd,
                     br(preco), "%d%%" % desc if desc else "", br(total)])
        if R.random() < 0.004:
            rows.append([""] * 10)  # linha em branco no meio
    header = ["pedido", "data_hora", "cliente", "vendedor", "produto", "categoria", "qtd", "preco_unit", "desconto",
              "total"]
    post = [["", "", "", "", "", "", "", "", "TOTAL", br(total_geral)]]
    write_csv("vendas_loja.csv", header, rows, delim=",", bom=True, lineterm="\r\n", post=post)


# ---------------------------------------------------------------- RH (Windows-1252)

DEPTOS = [("Operações", 40), ("Vendas", 20), ("Tecnologia", 15), ("Financeiro", 8), ("RH", 5), ("Marketing", 7),
          ("Jurídico", 3), ("Diretoria", 2)]
CARGOS = {"Operações": [("Assistente", 3200), ("Analista", 5200), ("Coordenador", 9800)],
          "Vendas": [("Vendedor", 3800), ("Executivo de contas", 7200), ("Gerente", 14000)],
          "Tecnologia": [("Desenvolvedor", 9500), ("Desenvolvedor sênior", 15800), ("Tech lead", 21000)],
          "Financeiro": [("Analista", 6100), ("Controller", 16500)], "RH": [("Analista", 5400), ("Gerente", 13500)],
          "Marketing": [("Analista", 5800), ("Designer", 6300)], "Jurídico": [("Advogado", 12500)],
          "Diretoria": [("Diretor", 38000)]}
UFS = [("SP", 55), ("RJ", 12), ("MG", 10), ("PR", 7), ("RS", 6), ("SC", 5), ("BA", 3), ("PE", 2)]


def rh(n=1200):
    rows = []
    used = set()
    for i in range(n):
        dep = weighted(DEPTOS)
        cargo, base = R.choice(CARGOS[dep])
        sal = round(base * R.lognormvariate(0, 0.15), 2)
        nome = name()
        if R.random() < 0.7:
            nome += " " + R.choice(LAST)  # nome completo, como no cadastro
        adm = rand_date(dt.date(2008, 1, 1), dt.date(2026, 11, 1))
        nasc = rand_date(dt.date(1962, 1, 1), dt.date(2004, 12, 31))
        adm_s = adm.strftime("%d/%m/%Y")
        if R.random() < 0.01:
            adm_s = "00/00/0000"
        elif R.random() < 0.005:
            adm_s = "15/03/2027"  # digitado errado: no futuro
        c = cpf()
        cpf_s = fmt_cpf(c) if R.random() > 0.3 else c
        parts = nome.split()
        user = (parts[0] + "." + parts[-1]).lower().replace("á", "a").replace("ã", "a").replace("ô", "o").replace("í", "i")
        k = 1
        while (user + (str(k) if k > 1 else "")) in used:
            k += 1  # homônimos ganham um número, como faz o TI
        user += str(k) if k > 1 else ""
        used.add(user)
        email = user + "@empresa.com.br"
        if R.random() < 0.02:
            email = email.replace("@", "")
        elif R.random() < 0.03:
            email = ""
        sexo = weighted([("F", 40), ("M", 40), ("Feminino", 6), ("Masculino", 6), ("f", 2), ("m", 2), ("", 4)])
        ativo = weighted([("S", 85), ("N", 15)])
        nota = R.choice(["1", "2", "3", "3", "4", "4", "4", "5", "5", "NA"])
        filhos = weighted([(0, 45), (1, 25), (2, 20), (3, 7), (4, 3)])
        rows.append(["%06d" % (100 + i), nome, cpf_s, dep, cargo, "R$ " + br(sal), adm_s, nasc.strftime("%d/%m/%Y"),
                     sexo, ativo, email, weighted(UFS), filhos, nota])
    header = ["matricula", "nome", "cpf", "departamento", "cargo", "salario", "data_admissao", "data_nascimento",
              "sexo", "ativo", "email", "uf", "filhos", "nota_avaliacao"]
    write_csv("rh_funcionarios.csv", header, rows, delim=";", encoding="cp1252", lineterm="\r\n")


# ---------------------------------------------------------------- extrato

def extrato():
    hist = [("PIX RECEBIDO", 1), ("PIX ENVIADO", -1), ("PAGTO BOLETO", -1), ("TED RECEBIDA", 1), ("TARIFA PACOTE", -1),
            ("COMPRA CARTAO DEBITO", -1), ("RENDIMENTO APLICACAO", 1), ("SAQUE 24H", -1), ("SALARIO", 1)]
    saldo = 4210.55
    rows = []
    d = dt.date(2026, 1, 2)
    while d <= dt.date(2026, 6, 30):
        for _ in range(R.choice([0, 1, 1, 2, 3])):
            h, sign = R.choice(hist)
            if h == "SALARIO":
                if d.day != 5:
                    continue
                v = 8740.0
            elif h == "TARIFA PACOTE":
                v = 49.9
            else:
                v = round(R.lognormvariate(4.5, 1.0), 2)
            v *= sign
            saldo += v
            if v < 0:
                val = R.choice([br(abs(v)) + "-", "(" + br(abs(v)) + ")", br(v)])
            else:
                val = br(v)
            rows.append([d.strftime("%d/%m/%Y"), h, str(R.randrange(100000, 999999)), val, br(saldo)])
        d += dt.timedelta(days=1)
    pre = [["BANCO EXEMPLO S.A. - EXTRATO DE CONTA CORRENTE"], ["Agência: 0001  Conta: 12345-6"],
           ["Período: 01/01/2026 a 30/06/2026"], []]
    post = [[], ["", "SALDO FINAL", "", "", br(saldo)], ["Extrato emitido em 01/07/2026 às 09:12"]]
    write_csv("extrato_bancario.csv", ["Data", "Histórico", "Documento", "Valor (R$)", "Saldo (R$)"], rows, delim=";",
              pre=pre, post=post, encoding="cp1252", lineterm="\r\n")


# ---------------------------------------------------------------- sensores

def sensores(n=50000):
    rows = []
    t = dt.datetime(2026, 10, 1)
    sensors = ["S%02d" % i for i in range(1, 13)]
    base = {s: R.uniform(18, 27) for s in sensors}
    for i in range(n):
        s = sensors[i % 12]
        hour = t.hour + t.minute / 60.0
        temp = base[s] + 4 * __import__("math").sin((hour - 9) / 24 * 6.283) + R.gauss(0, 0.6)
        hum = max(15, min(99, 70 - (temp - 20) * 2.5 + R.gauss(0, 4)))
        status = weighted([("ok", 90), ("OK", 5), ("erro", 2), ("falha leitura", 1), ("", 2)])
        temp_s = "%.2f" % temp
        if status in ("erro", "falha leitura"):
            temp_s = R.choice(["-999", "-999.0", "NaN", ""])
        bat = max(0, 100 - i / n * 60 + R.gauss(0, 1))
        # queda de energia: nada entre 08/10 02h e 09/10 14h
        if not (dt.datetime(2026, 10, 8, 2) <= t < dt.datetime(2026, 10, 9, 14)):
            rows.append([t.strftime("%Y-%m-%dT%H:%M:%SZ"), s, temp_s, "%.1f" % hum, "%.0f" % bat, status])
        if i % 12 == 11:
            t += dt.timedelta(minutes=5)
    write_csv("sensores_temperatura.csv", ["timestamp", "sensor_id", "temperatura_c", "umidade_pct", "bateria_pct",
                                           "status"], rows)


# ---------------------------------------------------------------- e-commerce americano

STATES = [("CA", 20), ("TX", 14), ("NY", 12), ("FL", 10), ("IL", 6), ("WA", 5), ("PA", 5), ("OH", 4), ("GA", 4),
          ("NC", 3), ("MA", 3), ("NJ", 3)]
US_PRODUCTS = [("Wireless Earbuds", 59.99), ("Phone Case", 14.99), ("USB-C Cable 2-pack", 9.99),
               ("Smart Watch", 199.0), ("Laptop Stand", 39.5), ("Mechanical Keyboard", 129.0), ("4K Monitor", 1249.0),
               ("Desk Lamp", 24.99), ("Backpack", 79.0), ("Coffee Grinder", 89.99)]


def ecommerce_us(n=6000):
    rows = []
    for i in range(n):
        prod, price = R.choice(US_PRODUCTS)
        q = weighted([(1, 70), (2, 18), (3, 7), (5, 3), (10, 2)])
        ship = 0.0 if price * q > 50 else 7.99
        total = price * q + ship
        d = rand_date(dt.date(2026, 1, 1), dt.date(2026, 11, 30))
        email = "%s.%s%d@%s" % (R.choice(FIRST).lower().replace("ã", "a").replace("é", "e").replace("í", "i")
                               .replace("á", "a").replace("ú", "u").replace("ô", "o").replace("ó", "o").replace(" ", ""),
                               R.choice(LAST).lower().replace("ú", "u").replace("ã", "a").replace("ç", "c").replace("ã", "a"),
                               R.randrange(99), R.choice(["gmail.com", "yahoo.com", "outlook.com", "icloud.com"]))
        coupon = R.choice(["", "", "", "", "", "", "SAVE10", "WELCOME", "BF2026"])
        rows.append([str(uuid.UUID(int=R.getrandbits(128))), d.strftime("%m/%d/%Y"), email, weighted(STATES), prod, q,
                     "$" + us(price), us(ship), "$" + us(total), coupon, weighted([("N", 92), ("Y", 8)])])
    write_csv("orders_us.csv", ["order_id", "order_date", "customer_email", "state", "product", "quantity",
                                "unit_price", "shipping", "order_total", "coupon", "returned"], rows)


# ---------------------------------------------------------------- pesquisa

COMENTARIOS = ["Atendimento rápido, gostei.", "Demorou para entregar.", "", "", "", "Produto veio com defeito, mas trocaram.",
               "Ótimo!", "Preço alto para o que oferece.", "Recomendo.\nVoltarei a comprar.", "App trava às vezes",
               "Nada a declarar", "-", "Entrega antes do prazo, \"perfeito\"."]


def pesquisa(n=2400):
    rows = []
    lik = [("Muito satisfeito", 30), ("Satisfeito", 38), ("Neutro", 15), ("Insatisfeito", 11), ("Muito insatisfeito", 6)]
    for i in range(n):
        when = rand_dt(dt.datetime(2026, 9, 1), dt.datetime(2026, 11, 30))
        idade = R.randint(18, 75)
        idade_s = str(idade) if R.random() > 0.06 else R.choice(["%d anos" % idade, "não informado", ""])
        nps = weighted([(10, 22), (9, 18), (8, 16), (7, 12), (6, 8), (5, 7), (4, 4), (3, 4), (2, 3), (1, 2), (0, 4)])
        sat = weighted(lik)
        rec = "Sim" if nps >= 8 else ("Não" if nps <= 5 else "Talvez")
        canal = weighted([("App", 45), ("Site", 30), ("Loja física", 15), ("Telefone", 10)])
        rows.append([when.strftime("%d/%m/%Y %H:%M:%S"), idade_s, weighted(CITIES), nps, rec, sat,
                     R.choice(COMENTARIOS), canal])
    write_csv("pesquisa_satisfacao.csv", ["Carimbo de data/hora", "Idade", "Cidade", "De 0 a 10, quanto você nos recomendaria?",
                                          "Recomendaria?", "Satisfação geral", "Comentários", "Canal"], rows)


# ---------------------------------------------------------------- contatos

def contatos(n=312):
    rows = []
    for i in range(n):
        nome = name()
        email = nome.lower().split()[0] + "%d@exemplo.com" % R.randrange(1000)
        tel = "(%d) 9%04d-%04d" % (R.choice([11, 19, 21, 31, 41, 48]), R.randrange(10000), R.randrange(10000))
        if R.random() < 0.13:
            tel = ""
        obs = "" if R.random() < 0.72 else R.choice(["cliente antigo", "ligar à tarde", "pediu orçamento", "não ligar"])
        rows.append([nome, email, tel, obs])
    for _ in range(6):
        rows.append(list(R.choice(rows)))
    write_csv("contatos.csv", ["nome", "email", "telefone", "observacao"], rows)


# ---------------------------------------------------------------- municípios

MUNIS = [("São Paulo", "SP", "Sudeste"), ("Rio de Janeiro", "RJ", "Sudeste"), ("Belo Horizonte", "MG", "Sudeste"),
         ("Salvador", "BA", "Nordeste"), ("Fortaleza", "CE", "Nordeste"), ("Recife", "PE", "Nordeste"),
         ("Curitiba", "PR", "Sul"), ("Porto Alegre", "RS", "Sul"), ("Manaus", "AM", "Norte"), ("Belém", "PA", "Norte"),
         ("Goiânia", "GO", "Centro-Oeste"), ("Brasília", "DF", "Centro-Oeste")]


def municipios(n=1800):
    rows = []
    regioes = {"SP": "Sudeste", "RJ": "Sudeste", "MG": "Sudeste", "ES": "Sudeste", "BA": "Nordeste", "CE": "Nordeste",
               "PE": "Nordeste", "MA": "Nordeste", "PB": "Nordeste", "PR": "Sul", "RS": "Sul", "SC": "Sul",
               "AM": "Norte", "PA": "Norte", "TO": "Norte", "GO": "Centro-Oeste", "MT": "Centro-Oeste", "MS": "Centro-Oeste",
               "DF": "Centro-Oeste"}
    ufs = list(regioes)
    code_prefix = {uf: 11 + i * 2 for i, uf in enumerate(ufs)}
    for i in range(n):
        uf = R.choice(ufs)
        pop = int(R.lognormvariate(9.6, 1.25))
        if i < len(MUNIS):
            nome, uf, _ = MUNIS[i]
            pop = R.randint(1_400_000, 12_400_000)
        else:
            nome = "%s %s" % (R.choice(["Santa", "São", "Nova", "Bom", "Porto", "Campo", "Vila", "Monte"]),
                              R.choice(["Esperança", "Jardim", "Alegre", "Horizonte", "Verde", "Feliz", "Belo", "Rico"]))
        area = round(R.lognormvariate(6.2, 1.1), 3)
        pib = round(pop * R.lognormvariate(3.2, 0.5), 0)
        idh = min(0.86, max(0.42, R.gauss(0.66, 0.07)))
        lat = R.uniform(-33.7, 5.2)
        lon = R.uniform(-73.9, -34.8)
        rows.append([str(code_prefix[uf] * 100000 + R.randrange(100000)), nome, uf, regioes[uf], pop, br(area, 3),
                     br(pib, 0), br(idh, 3), br(lat, 6, False), br(lon, 6, False), 2022])
    write_csv("municipios_ibge.csv", ["codigo_ibge", "municipio", "uf", "regiao", "populacao", "area_km2",
                                      "pib_mil_reais", "idh", "latitude", "longitude", "ano_referencia"], rows, delim=";")


# ---------------------------------------------------------------- notas (TSV)

def notas():
    rows = []
    alunos = [name() for _ in range(90)]
    discs = ["Matemática", "Português", "História", "Geografia", "Ciências", "Inglês"]
    for k, aluno in enumerate(alunos):
        turma = "ABC"[k % 3]
        talent = R.gauss(6.8, 1.4)
        for disc in discs:
            for bim in range(1, 5):
                nota = max(0, min(10, talent + R.gauss(0, 1.3) - (0.8 if disc == "Matemática" else 0)))
                s = br(round(nota * 2) / 2, 1)
                if R.random() < 0.02:
                    s = "AUS"
                elif R.random() < 0.01:
                    s = "-"
                faltas = weighted([(0, 50), (1, 20), (2, 12), (3, 8), (5, 6), (10, 4)])
                rows.append([aluno, turma, disc, "%dº bimestre" % bim, s, faltas])
    write_csv("notas_alunos.tsv", ["aluno", "turma", "disciplina", "bimestre", "nota", "faltas"], rows, delim="\t")


# ---------------------------------------------------------------- chamados

def chamados(n=4000):
    rows = []
    cats = [("Acesso/senha", 30), ("Impressora", 12), ("Rede", 15), ("Sistema ERP", 20), ("Hardware", 10),
            ("E-mail", 13)]
    atend = ["Lucas", "Fernanda", "Marcos", "Aline", "Rodrigo", "Bot"]
    for i in range(n):
        ab = rand_dt(dt.datetime(2026, 3, 1), dt.datetime(2026, 11, 30))
        pri = weighted([("Baixa", 40), ("Média", 35), ("Alta", 18), ("URGENTE", 4), ("alta", 2), ("media", 1)])
        hours = R.lognormvariate(1.8 if pri in ("Alta", "URGENTE", "alta") else 2.8, 0.9)
        fech = ab + dt.timedelta(hours=hours)
        fech_s = fech.strftime("%Y-%m-%d %H:%M") if R.random() > 0.07 else ""
        tempo = "%.1f" % hours if fech_s else ""
        if fech_s and R.random() < 0.004:
            tempo = "-%.1f" % hours  # data de fechamento antes da abertura
        sla = "sim" if hours < (8 if pri in ("Alta", "URGENTE", "alta") else 48) else "não"
        sat = R.choice(["", "", "", "5", "5", "4", "4", "3", "2", "1"]) if fech_s else ""
        rows.append([i + 1, ab.strftime("%Y-%m-%d %H:%M"), fech_s, pri, weighted(cats), R.choice(atend), tempo,
                     sat, sla if fech_s else ""])
    write_csv("chamados_suporte.csv", ["id", "aberto_em", "fechado_em", "prioridade", "categoria", "atendente",
                                       "tempo_resolucao_h", "satisfacao", "sla_cumprido"], rows)


# ---------------------------------------------------------------- acessos (grande)

def acessos(n=300000):
    rotas = [("/", 30), ("/produtos", 18), ("/produto/:id", 22), ("/carrinho", 8), ("/checkout", 4), ("/login", 6),
             ("/api/busca", 10), ("/static/app.js", 2)]
    paises = [("BR", 70), ("US", 9), ("PT", 6), ("AR", 4), ("MX", 3), ("DE", 2), ("??", 6)]
    path = os.path.join(OUT, "acessos_web_300k.csv")
    t = dt.datetime(2026, 11, 1)
    with open(path, "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(["timestamp", "ip", "metodo", "rota", "status", "tempo_ms", "bytes", "pais"])
        for i in range(n):
            t += dt.timedelta(milliseconds=R.randrange(1, 18000))
            st = weighted([(200, 88), (304, 5), (404, 4), (500, 1.5), (502, 0.5), (301, 1)])
            ms = int(R.lognormvariate(4.2, 0.8)) if st < 500 else int(R.lognormvariate(8, 0.5))
            w.writerow([t.strftime("%Y-%m-%d %H:%M:%S.%f")[:-3], "%d.%d.%d.%d" % (R.randrange(1, 255), R.randrange(256),
                        R.randrange(256), R.randrange(256)), weighted([("GET", 85), ("POST", 15)]), weighted(rotas), st,
                        ms, int(R.lognormvariate(9, 1.4)), weighted(paises)])


# ---------------------------------------------------------------- formato largo

def vendas_mensais_largo():
    meses = []
    for y in (2024, 2025, 2026):
        for m in ["jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez"]:
            meses.append("%s/%d" % (m, y % 100))
    rows = []
    for loja in range(1, 41):
        base = R.uniform(40000, 260000)
        row = ["Loja %02d" % loja, weighted([("Sudeste", 50), ("Sul", 20), ("Nordeste", 20), ("Centro-Oeste", 10)])]
        for k, _ in enumerate(meses):
            v = base * (1 + k * 0.01) * (1.35 if k % 12 in (10, 11) else 1) * R.uniform(0.85, 1.15)
            row.append(br(v) if k < 35 else "")
        rows.append(row)
    write_csv("vendas_mensais_largo.csv", ["loja", "regiao"] + meses, rows, delim=";")


# ---------------------------------------------------------------- bagunçado

def baguncado():
    path = os.path.join(OUT, "exportacao_baguncada.csv")
    header = ["Cliente", "Valor", "Data", "Status", "Valor", "", "Obs"]
    lines = [",".join(header)]
    for part in range(3):
        for i in range(250):
            v = R.lognormvariate(6, 1)
            cells = [name(), '"%s"' % br(v), rand_date(dt.date(2026, 1, 1), dt.date(2026, 11, 30)).strftime("%d/%m/%Y"),
                     R.choice(["pago", "Pago", "PAGO", "pendente", "Pendente", "cancelado", "NULL", "null"]),
                     '"%s"' % br(v), "", R.choice(["", "", "  ", "ver contrato", "cliente pediu desconto, \"urgente\""])]
            if R.random() < 0.03:
                cells = cells[:4]  # linha curta
            if R.random() < 0.02:
                cells.append("coluna a mais")
            lines.append(",".join(cells))
        if part < 2:
            lines.append(",".join(header))  # exportações coladas uma na outra
            lines.append("")
    with open(path, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")


# ---------------------------------------------------------------- xlsx mínimo (sem dependências)

EPOCH = dt.datetime(1899, 12, 30)


def col_letter(i):
    s = ""
    i += 1
    while i:
        i, r = divmod(i - 1, 26)
        s = chr(65 + r) + s
    return s


def cell_xml(ref, v):
    if v is None or v == "":
        return ""
    if isinstance(v, bool):
        return '<c r="%s" t="b"><v>%d</v></c>' % (ref, int(v))
    if isinstance(v, tuple) and v[0] == "err":
        return '<c r="%s" t="e"><v>%s</v></c>' % (ref, escape(v[1]))
    if isinstance(v, dt.datetime):
        return '<c r="%s" s="2"><v>%r</v></c>' % (ref, (v - EPOCH).total_seconds() / 86400.0)
    if isinstance(v, dt.date):
        return '<c r="%s" s="1"><v>%d</v></c>' % (ref, (dt.datetime(v.year, v.month, v.day) - EPOCH).days)
    if isinstance(v, (int, float)):
        return '<c r="%s"><v>%r</v></c>' % (ref, v)
    return '<c r="%s" t="inlineStr"><is><t xml:space="preserve">%s</t></is></c>' % (ref, escape(str(v)))


def write_xlsx(fname, sheets):
    """sheets: [(nome, linhas, merges)]"""
    path = os.path.join(OUT, fname)
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("[Content_Types].xml",
                   '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
                   '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
                   '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
                   '<Default Extension="xml" ContentType="application/xml"/>'
                   '<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>'
                   '<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>'
                   + "".join('<Override PartName="/xl/worksheets/sheet%d.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>' % (i + 1)
                             for i in range(len(sheets)))
                   + '</Types>')
        z.writestr("_rels/.rels",
                   '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
                   '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
                   '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>'
                   '</Relationships>')
        z.writestr("xl/workbook.xml",
                   '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
                   '<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" '
                   'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>'
                   + "".join('<sheet name="%s" sheetId="%d" r:id="rId%d"/>' % (escape(s[0]), i + 1, i + 1)
                             for i, s in enumerate(sheets))
                   + '</sheets></workbook>')
        z.writestr("xl/_rels/workbook.xml.rels",
                   '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
                   '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
                   + "".join('<Relationship Id="rId%d" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet%d.xml"/>' % (i + 1, i + 1)
                             for i in range(len(sheets)))
                   + '<Relationship Id="rId%d" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>' % (len(sheets) + 1)
                   + '</Relationships>')
        z.writestr("xl/styles.xml",
                   '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
                   '<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
                   '<fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>'
                   '<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>'
                   '<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>'
                   '<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>'
                   '<cellXfs count="3"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>'
                   '<xf numFmtId="14" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>'
                   '<xf numFmtId="22" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/></cellXfs>'
                   '</styleSheet>')
        for i, (_, rows, merges) in enumerate(sheets):
            body = []
            for r, row in enumerate(rows):
                cells = "".join(cell_xml("%s%d" % (col_letter(c), r + 1), v) for c, v in enumerate(row))
                if cells:
                    body.append('<row r="%d">%s</row>' % (r + 1, cells))
            merge = ""
            if merges:
                merge = '<mergeCells count="%d">%s</mergeCells>' % (len(merges), "".join('<mergeCell ref="%s"/>' % m for m in merges))
            z.writestr("xl/worksheets/sheet%d.xml" % (i + 1),
                       '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
                       '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>'
                       + "".join(body) + '</sheetData>' + merge + '</worksheet>')


def financeiro_xlsx():
    cats = [("Receita de serviços", 1, 30), ("Receita de produtos", 1, 15), ("Folha de pagamento", -1, 12),
            ("Aluguel", -1, 4), ("Fornecedores", -1, 20), ("Impostos", -1, 8), ("Marketing", -1, 6),
            ("Software e licenças", -1, 5)]
    centros = ["Matriz", "Filial Campinas", "Filial Curitiba", "Online"]
    lanc = [["Data", "Descrição", "Categoria", "Centro de custo", "Valor", "Conciliado", "Margem"]]
    for i in range(2500):
        cat, sign, _ = R.choice(cats)
        v = round(R.lognormvariate(8, 1.1), 2) * sign
        d = rand_date(dt.date(2025, 1, 1), dt.date(2026, 10, 31))
        margem = ("err", "#DIV/0!") if R.random() < 0.03 else round(R.uniform(-0.2, 0.6), 4)
        lanc.append([d, "%s - NF %d" % (cat, R.randrange(1000, 99999)), cat, R.choice(centros), v,
                     R.random() > 0.12, margem])
    resumo = [["Relatório financeiro consolidado"], ["Gerado em 05/11/2026"], [],
              ["Centro de custo", "Receitas", "Despesas", "Resultado"]]
    for c in centros:
        rec = R.uniform(400000, 1600000)
        desp = rec * R.uniform(0.6, 1.05)
        resumo.append([c, round(rec, 2), round(-desp, 2), round(rec - desp, 2)])
    resumo.append(["Total", ("err", "#REF!"), None, None])
    write_xlsx("financeiro.xlsx", [("Resumo", resumo, ["A1:D1"]), ("Lançamentos", lanc, None)])


def estoque_xlsx():
    rows = [["Controle de estoque — almoxarifado central"], [],
            ["SKU", "Produto", "Fornecedor", "Quantidade", "Custo unitário", "Preço de venda", "Última entrada", "Ativo"]]
    forn = ["Distribuidora Alfa", "Beta Importados", "Gama Ltda", "Delta Comércio", "ALFA DISTRIBUIDORA"]
    for i in range(900):
        custo = round(R.lognormvariate(3.5, 1), 2)
        q = int(R.lognormvariate(3, 1.2)) if R.random() > 0.08 else 0
        last = rand_date(dt.date(2024, 6, 1), dt.date(2026, 11, 20)) if R.random() > 0.05 else None
        rows.append(["%07d" % (i * 37 + 11), "Item %d" % (i + 1), R.choice(forn), q, custo,
                     round(custo * R.uniform(1.2, 2.4), 2), last, R.random() > 0.1])
    write_xlsx("estoque.xlsx", [("Estoque", rows, ["A1:H1"])])


# ---------------------------------------------------------------- segunda leva

def call_center(n=6000):
    """Durações em hh:mm:ss (e às vezes m:ss ou segundos), horário comercial,
    ISO com T e Z, CSAT com muitos vazios e um agente bem pior que os outros."""
    agentes = ["Aline", "Bruno", "Camila", "Diego", "Elisa", "Fábio", "Gisele", "Hugo"]
    rows = []
    for i in range(n):
        d = rand_date(dt.date(2026, 9, 1), dt.date(2026, 11, 30))
        if d.weekday() >= 5 and R.random() < 0.85:
            d -= dt.timedelta(days=d.weekday() - R.randrange(5))  # quase nada no fim de semana
        hour = int(weighted([(h, w) for h, w in zip(range(8, 21), [3, 8, 10, 9, 5, 4, 7, 9, 8, 6, 4, 2, 1])]))
        t = dt.datetime(d.year, d.month, d.day, hour, R.randrange(60), R.randrange(60))
        ag = R.choice(agentes)
        fila = weighted([("Suporte", 55), ("Vendas", 25), ("Financeiro", 20)])
        secs = int(R.lognormvariate(5.4 if fila != "Vendas" else 5.9, 0.6))
        if R.random() < 0.9:
            dur = "%02d:%02d:%02d" % (secs // 3600, secs // 60 % 60, secs % 60)
        elif R.random() < 0.5:
            dur = "%d:%02d" % (secs // 60, secs % 60)  # m:ss
        else:
            dur = str(secs)  # segundos
        espera = int(R.lognormvariate(3.5, 1.0))
        res = weighted([("Resolvido", 62), ("Transferido", 15), ("Abandonada", 13), ("Retorno agendado", 10)])
        if res == "Abandonada":
            dur = ""
        csat = ""
        if res != "Abandonada" and R.random() < 0.4:
            base = 4.2 if ag != "Hugo" else 2.6
            csat = str(max(1, min(5, int(round(R.gauss(base, 0.9))))))
        ts = t.strftime("%Y-%m-%dT%H:%M:%SZ") if R.random() < 0.8 else t.strftime("%Y-%m-%d %H:%M:%S")
        rows.append(["L%06d" % (i + 1), ts, ag, fila, dur, espera, res, csat])
    write_csv("call_center.csv", ["id_ligacao", "inicio", "agente", "fila", "duracao", "espera_seg", "resultado",
                                  "csat"], rows, bom=True)


def relatorio_subtotais():
    """Relatório exportado de um sistema: título, subtotal por região no meio
    dos dados, linhas em branco entre grupos, total geral, % como texto."""
    regioes = {"Sudeste": ["SP", "RJ", "MG"], "Sul": ["PR", "SC", "RS"], "Nordeste": ["BA", "PE", "CE"]}
    rows = []
    grand_v = grand_m = 0.0
    for reg, ufs in regioes.items():
        sub_v = sub_m = 0.0
        for _ in range(R.randrange(14, 22)):
            meta = round(R.uniform(80, 250), 0) * 1000
            vendas = meta * R.uniform(0.6, 1.35) * (0.85 if reg == "Nordeste" else 1)
            sub_v += vendas
            sub_m += meta
            rows.append([reg, R.choice(ufs), name(), "R$ " + br(vendas), "R$ " + br(meta), br(vendas / meta * 100, 1) + "%"])
        rows.append(["Subtotal " + reg, "", "", "R$ " + br(sub_v), "R$ " + br(sub_m), br(sub_v / sub_m * 100, 1) + "%"])
        rows.append([])
        grand_v += sub_v
        grand_m += sub_m
    rows.append(["TOTAL GERAL", "", "", "R$ " + br(grand_v), "R$ " + br(grand_m), br(grand_v / grand_m * 100, 1) + "%"])
    pre = [["Relatório de vendas x meta - 3º trimestre 2026"], ["Emitido por: sistema comercial"], []]
    write_csv("relatorio_subtotais.csv", ["Região", "UF", "Vendedor", "Vendas", "Meta", "Atingimento"], rows,
              delim=";", pre=pre)


def pib_anos():
    """Formato largo com anos no cabeçalho: o cabeçalho é todo número."""
    ufs = ["AC", "AL", "AM", "AP", "BA", "CE", "DF", "ES", "GO", "MA", "MG", "MS", "MT", "PA", "PB", "PE", "PI",
           "PR", "RJ", "RN", "RO", "RR", "RS", "SC", "SE", "SP", "TO"]
    anos = list(range(2016, 2024))
    rows = []
    for uf in ufs:
        base = R.lognormvariate(11.5, 1.1)
        row = [uf]
        for k, _ in enumerate(anos):
            crise = 0.94 if anos[k] == 2020 else 1
            row.append(br(base * (1.045 ** k) * crise * R.uniform(0.97, 1.03), 0))
        rows.append(row)
    write_csv("pib_uf_anos.csv", ["UF"] + [str(a) for a in anos], rows, delim=";")


def clientes_latin1(n=900):
    """Cadastro antigo em Windows-1252, com acentos quebrados de uma
    conversão anterior, CEP sem zero à esquerda, telefone como número,
    renda escrita de vários jeitos e datas com ano de dois dígitos."""
    cidades = [("São Paulo", "01310-100"), ("Santo André", "09010-000"), ("Campinas", "13010-000"),
               ("Ribeirão Preto", "14010-000"), ("Guarulhos", "07010-000"), ("Osasco", "06010-000")]
    rows = []
    for i in range(n):
        cid, cep = R.choice(cidades)
        if R.random() < 0.06:
            cid = cid.encode("utf-8").decode("cp1252", errors="replace")  # SÃ£o Paulo
        r = R.random()
        if r < 0.15:
            cep = cep.replace("-", "").lstrip("0")  # Excel comeu o zero
        elif r < 0.35:
            cep = cep.replace("-", "")
        nasc = rand_date(dt.date(1950, 1, 1), dt.date(2006, 12, 31))
        nasc_s = nasc.strftime("%d/%m/%y") if R.random() < 0.7 else nasc.strftime("%d/%m/%Y")
        renda = R.lognormvariate(8.4, 0.6)
        rr = R.random()
        if rr < 0.6:
            renda_s = "R$ " + br(renda)
        elif rr < 0.8:
            renda_s = str(int(renda))
        elif rr < 0.9:
            renda_s = br(renda / 1000, 1) + " mil"
        else:
            renda_s = R.choice(["", "não informado", "-"])
        email = name().lower().replace(" ", ".") + "@" + R.choice(["gmail.com", "hotmail.com", "uol.com.br"])
        if R.random() < 0.05:
            email = " " + email.upper()
        if R.random() < 0.02:
            email = email.replace("@", "")
        tel = "11" + "9" + "%08d" % R.randrange(10 ** 8)
        desde = R.randrange(2012, 2027)
        rows.append([name(), fmt_cpf(cpf()), nasc_s, cid, cep, tel, email, renda_s, desde])
    write_csv("clientes_latin1.csv", ["Nome", "CPF", "Nascimento", "Cidade", "CEP", "Telefone", "E-mail",
                                      "Renda mensal", "Cliente desde"], rows, delim=";", encoding="cp1252",
              lineterm="\r\n")


def eventos_app(n=20000):
    """Eventos de app: timestamp Unix, valor em centavos só nas compras,
    versão do app que não pode virar número nem data."""
    eventos = [("app_open", 40), ("view_item", 35), ("add_to_cart", 15), ("purchase", 6), ("logout", 4)]
    users = [str(uuid.UUID(int=R.getrandbits(128))) for _ in range(1500)]
    t0 = int(dt.datetime(2026, 11, 1).timestamp())
    rows = []
    for i in range(n):
        ev = weighted(eventos)
        plat = weighted([("android", 55), ("ios", 35), ("web", 10)])
        ver = weighted([("3.2.1", 50), ("3.2.0", 25), ("3.1.9", 15), ("2.9.14", 10)])
        valor = str(int(R.lognormvariate(8.6, 0.8))) if ev == "purchase" else ""
        rows.append([R.choice(users), ev, t0 + R.randrange(30 * 86400), plat, ver, valor])
    rows.sort(key=lambda r: r[2])
    write_csv("eventos_app.csv", ["user_id", "evento", "ts", "plataforma", "versao_app", "valor_centavos"], rows)


def orcado_realizado_xlsx():
    """Orçado x realizado por mês, centro de custo e conta."""
    centros = ["Comercial", "Operações", "TI", "Administrativo"]
    contas = ["Pessoal", "Viagens", "Software", "Serviços de terceiros", "Marketing", "Infraestrutura"]
    rows = [["Mês", "Centro de custo", "Conta", "Orçado", "Realizado"]]
    for m in range(1, 12):
        for c in centros:
            for k in contas:
                orc = round(R.uniform(5, 80), 0) * 1000
                fator = R.uniform(0.75, 1.15) * (1.25 if c == "TI" and k == "Software" else 1)
                rows.append([dt.date(2026, m, 1), c, k, orc, round(orc * fator, 2) if m < 11 else None])
    write_xlsx("orcado_realizado.xlsx", [("Orçamento 2026", rows, None)])


def lista_presenca():
    rows = []
    for _ in range(38):
        rows.append([name(), "X" if R.random() < 0.82 else "", R.choice([""] * 8 + ["chegou atrasado", "saiu cedo"])])
    write_csv("lista_presenca.csv", ["Nome", "Presente", "Observação"], rows, delim=";")


def medicoes_sem_cabecalho():
    lines = []
    for i in range(400):
        v = R.gauss(12.5, 1.4)
        if R.random() < 0.01:
            lines.append("ERR")
        elif R.random() < 0.02:
            lines.append("-9999")
        else:
            lines.append(("%.2f" % v).replace(".", ","))
    with open(os.path.join(OUT, "medicoes_sem_cabecalho.csv"), "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")


def dre_duas_linhas_xlsx():
    """Cabeçalho em duas linhas com células mescladas: "Receita" em cima de
    2025 e 2026, "Custo" em cima de 2025 e 2026."""
    rows = [["Resultado por loja"], [],
            ["Loja", "Região", "Receita", None, "Custo", None, "Funcionários"],
            [None, None, 2025, 2026, 2025, 2026, None]]
    regioes = ["Sudeste", "Sul", "Nordeste", "Centro-Oeste"]
    for i in range(1, 31):
        rec25 = round(R.uniform(800000, 3000000), 2)
        rec26 = round(rec25 * R.uniform(0.85, 1.3), 2)
        rows.append(["Loja %02d" % i, R.choice(regioes), rec25, rec26,
                     round(rec25 * R.uniform(0.55, 0.9), 2), round(rec26 * R.uniform(0.55, 0.9), 2),
                     R.randrange(8, 60)])
    write_xlsx("dre_duas_linhas.xlsx", [("DRE", rows, ["A1:G1", "C3:D3", "E3:F3", "A3:A4", "B3:B4", "G3:G4"])])


def balancete():
    """Plano de contas com contas sintéticas (1, 1.1) que já somam as
    analíticas (1.1.01): somar a coluna toda conta tudo duas vezes.
    Negativos entre parênteses, zero como "-", separador ;."""
    tree = {
        "1": "ATIVO", "1.1": "Ativo circulante", "1.1.01": "Caixa", "1.1.02": "Bancos conta movimento",
        "1.1.03": "Aplicações financeiras", "1.1.04": "Clientes", "1.1.05": "Estoques",
        "1.2": "Ativo não circulante", "1.2.01": "Imobilizado", "1.2.02": "(-) Depreciação acumulada",
        "1.2.03": "Intangível",
        "2": "PASSIVO", "2.1": "Passivo circulante", "2.1.01": "Fornecedores", "2.1.02": "Salários a pagar",
        "2.1.03": "Impostos a recolher", "2.1.04": "Empréstimos de curto prazo",
        "2.2": "Passivo não circulante", "2.2.01": "Financiamentos",
        "3": "RECEITAS", "3.1": "Receita bruta", "3.1.01": "Venda de produtos", "3.1.02": "Prestação de serviços",
        "3.2": "Deduções", "3.2.01": "Impostos sobre vendas", "3.2.02": "Devoluções",
        "4": "DESPESAS", "4.1": "Despesas operacionais", "4.1.01": "Salários", "4.1.02": "Encargos",
        "4.1.03": "Aluguel", "4.1.04": "Energia", "4.1.05": "Telefone e internet", "4.1.06": "Material de escritório",
        "4.2": "Despesas financeiras", "4.2.01": "Juros", "4.2.02": "Tarifas bancárias",
    }
    leaf = {}
    for code in tree:
        if code.count(".") == 2:
            v = R.lognormvariate(10.5, 1.2)
            if code in ("1.2.02", "3.2.01", "3.2.02"):
                v = -v
            leaf[code] = (round(v * R.uniform(0.7, 1.0), 2), round(v * R.uniform(0.2, 0.5), 2),
                          round(v * R.uniform(0.1, 0.4), 2))
            if R.random() < 0.15:
                leaf[code] = (leaf[code][0], 0.0, leaf[code][2])

    def total(code):
        kids = [k for k in leaf if k.startswith(code + ".")]
        return tuple(round(sum(leaf[k][i] for k in kids), 2) for i in range(3))

    def money(x):
        if x == 0:
            return "-"
        s = br(abs(x))
        return "(%s)" % s if x < 0 else s

    rows = []
    for code, nome in tree.items():
        ant, deb, cred = leaf[code] if code in leaf else total(code)
        atual = round(ant + deb - cred, 2)
        rows.append([code, nome, money(ant), money(deb), money(cred), money(atual)])
    write_csv("balancete.csv", ["Conta", "Descrição", "Saldo anterior", "Débito", "Crédito", "Saldo atual"],
              rows, delim=";", encoding="cp1252", lineterm="\r\n",
              pre=[["EMPRESA EXEMPLO LTDA"], ["Balancete de verificação - período 01/10/2026 a 31/10/2026"], []])


def vendas_serial_excel():
    """Datas que viraram número de série do Excel ao colar no CSV, dinheiro
    em formato contábil ("R$ -" para zero, espaço depois do símbolo) e
    uma coluna de percentual guardada como fração em parte das linhas."""
    rows = []
    base = dt.date(1899, 12, 30)
    for i in range(1500):
        d = rand_date(dt.date(2025, 1, 1), dt.date(2026, 11, 20))
        serial = (d - base).days
        bruto = round(R.lognormvariate(6.5, 0.9), 2)
        desc = R.choice([0, 0, 0, 0.05, 0.1, 0.15])
        frete = R.choice([0, 0, 19.9, 29.9, 49.9])
        canal = weighted([("Loja", 50), ("Site", 35), ("Marketplace", 15)])
        rows.append([serial, canal, "R$ %s" % br(bruto), ("%d%%" % (desc * 100)) if R.random() < 0.7 else str(desc).replace(".", ","),
                     "R$ -" if frete == 0 else "R$ %s" % br(frete)])
    write_csv("vendas_serial_excel.csv", ["Data", "Canal", "Valor bruto", "Desconto", "Frete"], rows, delim=";")


def chamados_multilinha():
    """Descrições com quebra de linha dentro das aspas, ; sobrando no fim
    de cada linha (uma coluna vazia sem nome), CRLF."""
    textos = ["Cliente relata que o sistema trava ao emitir nota.\nJá reiniciou duas vezes.",
              "Impressora do financeiro sem toner", "Solicita acesso à pasta \"Contratos 2026\"",
              "Erro 500 ao salvar pedido;\nprint em anexo", "Troca de senha", "VPN cai toda hora\n\nUsuário em home office",
              "Lentidão no ERP pela manhã", "Novo colaborador: criar e-mail e usuário"]
    rows = []
    for i in range(700):
        t = rand_dt(dt.datetime(2026, 10, 1), dt.datetime(2026, 11, 30, 18))
        rows.append(["#%05d" % (i + 1), t.strftime("%d/%m/%Y %H:%M"), R.choice(textos),
                     weighted([("Aberto", 20), ("Em andamento", 25), ("Fechado", 55)]),
                     R.choice(["Ana", "Bruno", "Carla", "Daniel"]), ""])
    write_csv("chamados_multilinha.csv", ["Protocolo", "Abertura", "Descrição", "Situação", "Responsável", ""],
              rows, delim=";", lineterm="\r\n")


def forms_multipla_escolha():
    """Formulário com pergunta de várias respostas na mesma célula
    ("Instagram, WhatsApp"), escala de 1 a 5 e texto livre."""
    redes = [("WhatsApp", 85), ("Instagram", 60), ("YouTube", 45), ("TikTok", 30), ("Facebook", 25),
             ("LinkedIn", 15), ("X (Twitter)", 8)]
    rows = []
    for i in range(1200):
        t = rand_dt(dt.datetime(2026, 11, 3, 8), dt.datetime(2026, 11, 28, 23))
        usa = [r for r, w in redes if R.random() * 100 < w] or ["WhatsApp"]
        idade = weighted([("18 a 24", 20), ("25 a 34", 30), ("35 a 44", 25), ("45 a 59", 18), ("60 ou mais", 7)])
        if idade in ("45 a 59", "60 ou mais") and "TikTok" in usa and R.random() < 0.7:
            usa.remove("TikTok")
        horas = weighted([("Menos de 1 hora", 15), ("De 1 a 3 horas", 45), ("De 3 a 5 horas", 28), ("Mais de 5 horas", 12)])
        nota = str(min(5, max(1, int(round(R.gauss(3.6, 1.0))))))
        coment = R.choice(["", "", "", "Uso mais à noite", "Só pelo celular", "Queria usar menos", "Trabalho com redes sociais"])
        rows.append([t.strftime("%d/%m/%Y %H:%M:%S"), idade, ", ".join(usa), horas, nota, coment])
    write_csv("forms_redes_sociais.csv", ["Carimbo de data/hora", "Faixa etária", "Quais redes sociais você usa?",
                                          "Quanto tempo por dia nas redes?", "De 1 a 5, quanto as redes ajudam no seu trabalho?",
                                          "Comentários"], rows)


def indicadores_longo():
    """Formato longo: cada linha é um indicador de uma unidade num mês.
    Somar "valor" mistura reais, pessoas e notas."""
    unidades = ["Centro", "Zona Norte", "Zona Sul", "ABC", "Campinas"]
    rows = []
    for m in range(1, 12):
        for u in unidades:
            base = R.uniform(0.7, 1.3)
            rows.append(["%02d/2026" % m, u, "Receita", br(round(base * R.uniform(380000, 520000), 2))])
            rows.append(["%02d/2026" % m, u, "Clientes ativos", str(int(base * R.uniform(900, 1300)))])
            rows.append(["%02d/2026" % m, u, "Ticket médio", br(round(R.uniform(320, 450), 2))])
            rows.append(["%02d/2026" % m, u, "NPS", str(int(R.uniform(35, 75)))])
            if R.random() < 0.9:
                rows.append(["%02d/2026" % m, u, "Reclamações", str(int(R.uniform(5, 60)))])
    write_csv("indicadores_longo.csv", ["mes", "unidade", "indicador", "valor"], rows, delim=";")


def crm_export():
    """Exportação de CRM: dezenas de colunas, a maioria vazia, cabeçalhos em
    inglês com espaços, datas ISO com fuso, valores com ponto decimal."""
    stages = [("Closed Won", 22), ("Closed Lost", 30), ("Negotiation", 12), ("Proposal Sent", 14),
              ("Qualified", 12), ("Discovery", 10)]
    owners = ["Marina Alves", "Rodrigo Lopes", "Tatiane Reis", "Vinícius Prado", "(no owner)"]
    cols = ["Record ID", "Deal Name", "Deal Stage", "Amount", "Close Date", "Create Date", "Deal owner", "Pipeline",
            "Deal Type", "Priority", "Lead Source", "Next Step", "Forecast Category", "Forecast Probability",
            "Last Activity Date", "Number of Contacts", "Associated Company", "Associated Contact",
            "Amount in company currency", "Currency"]
    empty = ["Custom Field %d" % i for i in range(1, 19)] + ["Lost Reason (old)", "Campaign", "Partner", "Notes"]
    rows = []
    for i in range(1800):
        create = rand_dt(dt.datetime(2025, 6, 1), dt.datetime(2026, 11, 25))
        stage = weighted(stages)
        close = create + dt.timedelta(days=int(R.lognormvariate(3.3, 0.7)))
        amount = round(R.lognormvariate(9.3, 0.8), 2) if R.random() > 0.08 else ""
        prob = {"Closed Won": 1.0, "Closed Lost": 0.0, "Negotiation": 0.8, "Proposal Sent": 0.6, "Qualified": 0.3, "Discovery": 0.1}[stage]
        row = [str(9000000000 + i * 37), "Deal %d - %s" % (i + 1, R.choice(["Expansão", "Novo cliente", "Renovação"])),
               stage, amount, close.strftime("%Y-%m-%dT%H:%M:%S-03:00") if stage.startswith("Closed") or R.random() < 0.6 else "",
               create.strftime("%Y-%m-%dT%H:%M:%S-03:00"), weighted([(o, 20) for o in owners]), "Sales Pipeline",
               R.choice(["newbusiness", "existingbusiness", ""]), R.choice(["", "", "high", "medium", "low"]),
               weighted([("Organic Search", 30), ("Referral", 20), ("Paid Search", 25), ("Events", 10), ("", 15)]),
               "", "", prob, (create + dt.timedelta(days=R.randrange(0, 60))).strftime("%Y-%m-%d"),
               R.randrange(0, 6), "", "", amount, "BRL"]
        row += ["" for _ in empty]
        if R.random() < 0.02:
            row[-1] = "ligar de novo"
        rows.append(row)
    write_csv("crm_negocios.csv", cols + empty, rows)


def forms_grade():
    """Pergunta em grade do Google Forms: uma coluna por item, "Pergunta
    [Item]", com notas de 1 a 5 numa e palavras (Péssimo…Ótimo) na outra."""
    itens = [("Atendimento", 4.3), ("Preço", 2.9), ("Prazo de entrega", 3.6), ("Qualidade do produto", 4.0),
             ("Site / app", 3.4)]
    palavras = ["Péssimo", "Ruim", "Regular", "Bom", "Ótimo"]
    rows = []
    rng = random.Random(5)
    for i in range(640):
        t = dt.datetime(2026, 10, 1, 8) + dt.timedelta(minutes=rng.randrange(60 * 24 * 60))
        notas = []
        for _, base in itens:
            notas.append("" if rng.random() < 0.04 else str(min(5, max(1, int(round(rng.gauss(base, 0.9)))))))
        aval = []
        for _, base in itens[:3]:
            k = min(5, max(1, int(round(rng.gauss(base - 0.2, 1.0)))))
            aval.append(palavras[k - 1])
        canal = rng.choice(["Loja", "Site", "App"])
        rows.append([t.strftime("%d/%m/%Y %H:%M:%S"), canal] + notas + aval)
    header = (["Carimbo de data/hora", "Onde você comprou?"]
              + ["Dê uma nota de 1 a 5 para cada item [%s]" % n for n, _ in itens]
              + ["Como você avalia: [%s]" % n for n, _ in itens[:3]])
    write_csv("forms_grade.csv", header, rows)


def notas_fiscais():
    """Notas fiscais exportadas do sistema e passadas pelo Excel: a chave de
    acesso (44 dígitos) virou notação científica em parte das linhas, notas
    canceladas no meio das autorizadas, total = produtos − desconto + frete + IPI."""
    rng = random.Random(11)
    emitentes = [("12.345.678/0001-90", "Alfa Distribuidora Ltda", "SP"), ("23.456.789/0001-01", "Beta Indústria S.A.", "MG"),
                 ("34.567.890/0001-12", "Gama Comércio Eireli", "PR")]
    ufs = [("SP", 40), ("RJ", 15), ("MG", 12), ("PR", 8), ("RS", 7), ("BA", 6), ("SC", 5), ("PE", 4), ("GO", 3)]
    ncms = ["8471.30.12", "8471.41.10", "8528.52.00", "8504.40.10", "8544.42.00", "9403.30.00", "9401.30.10"]
    rows = []
    for i in range(2200):
        cnpj, nome, uf_orig = emitentes[rng.choice([0, 0, 1, 2])]
        uf = weighted([(u, w) for u, w in ufs])
        cfop = ("5" if uf == uf_orig else "6") + rng.choice(["102", "102", "102", "405", "910"])
        t = dt.datetime(2026, 9, 1) + dt.timedelta(minutes=rng.randrange(60 * 24 * 90))
        prod = round(rng.lognormvariate(8, 1.0), 2)
        desc = round(prod * rng.choice([0, 0, 0, 0.03, 0.05, 0.1]), 2)
        frete = rng.choice([0, 0, 35.0, 80.0, 150.0])
        ipi = round(prod * (0.05 if cfop.endswith("102") else 0), 2)
        total = round(prod - desc + frete + ipi, 2)
        sit = weighted([("Autorizada", 94), ("Cancelada", 5), ("Denegada", 1)])
        chave = "".join(str(rng.randrange(10)) for _ in range(44))
        if rng.random() < 0.3:
            chave = ("%.5E" % int(chave)).replace(".", ",")  # o Excel comeu os dígitos
        rows.append([chave, 100000 + i, 1, t.strftime("%Y-%m-%dT%H:%M:%S-03:00"), cnpj, nome, uf, cfop, rng.choice(ncms),
                     br(prod), br(desc), br(frete), br(ipi), br(total), sit])
    write_csv("notas_fiscais.csv", ["Chave de acesso", "Número", "Série", "Emissão", "CNPJ emitente", "Emitente",
                                    "UF destino", "CFOP", "NCM", "Valor dos produtos", "Desconto", "Frete", "IPI",
                                    "Valor total", "Situação"], rows, delim=";")


def folha_pagamento():
    """Folha de três meses: proventos e descontos que devem fechar com o
    líquido, adicional noturno quase sempre vazio, alguns líquidos
    ajustados à mão."""
    rng = random.Random(12)
    cargos = [("Auxiliar", 1900), ("Operador", 2600), ("Técnico", 4200), ("Analista", 6500), ("Supervisor", 8200),
              ("Gerente", 14500)]
    deptos = ["Produção", "Logística", "Administrativo", "Comercial", "Manutenção"]
    pessoas = []
    for m in range(1, 181):
        cargo, base = rng.choice(cargos)
        pessoas.append((str(m).zfill(5), "%s %s" % (rng.choice(FIRST), rng.choice(LAST)), rng.choice(deptos), cargo,
                        round(base * rng.uniform(0.9, 1.2), 2), rng.random() < 0.15))
    rows = []
    for comp in ["09/2026", "10/2026", "11/2026"]:
        for mat, nome, dep, cargo, base, noturno in pessoas:
            he = round(base / 220 * 1.5 * rng.choice([0, 0, 0, 2, 4, 8, 12]), 2)
            adn = round(base * 0.2, 2) if noturno else None
            prov = round(base + he + (adn or 0), 2)
            inss = round(min(prov, 8157.41) * 0.11, 2)
            irrf = round(max(0.0, (prov - inss) * 0.15 - 380), 2)
            vt = round(base * 0.06, 2) if rng.random() < 0.7 else 0.0
            desc = round(inss + irrf + vt, 2)
            liq = round(prov - desc, 2)
            if rng.random() < 0.01:
                liq = round(liq + rng.choice([-100, 50, 200]), 2)  # ajuste manual
            rows.append([mat, nome, dep, cargo, comp, br(base), br(he), br(adn) if adn else "", br(prov), br(inss),
                         br(irrf), br(vt), br(desc), br(liq)])
    write_csv("folha_pagamento.csv", ["Matrícula", "Nome", "Departamento", "Cargo", "Competência", "Salário base",
                                      "Horas extras", "Adicional noturno", "Total proventos", "INSS", "IRRF",
                                      "Vale transporte", "Total descontos", "Líquido"], rows, delim=";")


def extrato_banco_digital():
    """Extrato de banco digital: ponto decimal, identificador UUID e o tipo
    da transação só no começo da descrição ("Compra no débito - PADARIA")."""
    rng = random.Random(13)
    tipos = [("Compra no débito", -1, 40, 3.5), ("Transferência enviada pelo Pix", -1, 20, 4.5),
             ("Transferência recebida pelo Pix", 1, 12, 5.0), ("Pagamento de boleto efetuado", -1, 8, 5.5),
             ("Pagamento de fatura", -1, 3, 7.0), ("Aplicação RDB", -1, 4, 6.0), ("Resgate RDB", 1, 3, 6.0),
             ("Transferência Recebida", 1, 2, 8.6)]
    lojas = ["PADARIA PAO QUENTE", "SUPERMERCADO BOM PRECO", "POSTO SHELL AV BRASIL", "FARMACIA SAO JOAO", "UBER *TRIP",
             "IFOOD *RESTAURANTE", "MERCADO LIVRE", "AMAZON BR"]
    contas = ["ENEL DISTRIBUICAO SP", "SABESP", "CLARO S.A.", "CONDOMINIO ED. AURORA", "PREFEITURA DE SAO PAULO"]
    rows = []
    d = dt.date(2026, 8, 1)
    while d <= dt.date(2026, 11, 30):
        for _ in range(rng.choice([1, 2, 2, 3, 4])):
            tipo, sign, w, mu = weighted([((t, s, w, m), w) for t, s, w, m in tipos])
            v = round(rng.lognormvariate(mu, 0.7), 2) * sign
            if tipo == "Compra no débito":
                desc = "%s - %s" % (tipo, rng.choice(lojas))
            elif "Pix" in tipo:
                pessoa = name().upper()
                desc = "%s - %s - •••.%03d.%03d-•• - NU PAGAMENTOS - IP (0260) Agência: 1 Conta: %d-%d" % (
                    tipo, pessoa, rng.randrange(1000), rng.randrange(1000), rng.randrange(10**6, 10**7), rng.randrange(10))
            elif tipo == "Pagamento de boleto efetuado":
                desc = "%s - %s" % (tipo, rng.choice(contas))
            else:
                desc = tipo
            rows.append([d.strftime("%d/%m/%Y"), "%.2f" % v, str(uuid.UUID(int=rng.getrandbits(128))), desc])
        d += dt.timedelta(days=1)
    write_csv("extrato_banco_digital.csv", ["Data", "Valor", "Identificador", "Descrição"], rows)


def vendas_pivot_export():
    """Relatório exportado de uma tabela dinâmica: Região e Vendedor só na
    primeira linha de cada grupo (as de baixo ficam vazias), subtotal por
    região e total geral no fim."""
    r = random.Random(14)
    rows = [["Vendas por região e vendedor - 1º semestre 2026"], [],
            ["Região", "Vendedor", "Mês", "Pedidos", "Faturamento"]]
    nomes = ["Ana Paula", "Bruno Lima", "Carla Souza", "Diego Alves", "Elisa Rocha", "Fábio Nunes",
             "Gabriela Reis", "Heitor Melo", "Iara Costa", "João Pedro", "Karen Dias", "Lucas Prado"]
    meses = ["jan/2026", "fev/2026", "mar/2026", "abr/2026", "mai/2026", "jun/2026"]
    peso = {"Sudeste": 1.6, "Sul": 1.1, "Nordeste": 0.9, "Centro-Oeste": 0.7}
    total_p, total_f = 0, 0.0
    k = 0
    for reg, w in peso.items():
        sub_p, sub_f = 0, 0.0
        for _ in range(3):
            nome = nomes[k]
            k += 1
            for j, mes in enumerate(meses):
                p = max(1, int(r.gauss(40 * w, 8)))
                f = round(p * r.uniform(850, 1250), 2)
                sub_p += p
                sub_f += f
                rows.append([reg if (j == 0 and nome == nomes[k - 1] and (k - 1) % 3 == 0) else None,
                             nome if j == 0 else None, mes, p, f])
        rows.append(["Total " + reg, None, None, sub_p, round(sub_f, 2)])
        total_p += sub_p
        total_f += sub_f
    rows.append(["Total geral", None, None, total_p, round(total_f, 2)])
    write_xlsx("vendas_pivot_export.xlsx", [("Planilha1", rows, ["A1:E1"])])


def main():
    os.makedirs(OUT, exist_ok=True)
    rows = imoveis()
    imoveis_sem_cabecalho(rows)
    vendas()
    rh()
    extrato()
    sensores()
    ecommerce_us()
    pesquisa()
    contatos()
    municipios()
    notas()
    chamados()
    vendas_mensais_largo()
    baguncado()
    financeiro_xlsx()
    estoque_xlsx()
    acessos()
    call_center()
    relatorio_subtotais()
    pib_anos()
    clientes_latin1()
    eventos_app()
    orcado_realizado_xlsx()
    lista_presenca()
    medicoes_sem_cabecalho()
    dre_duas_linhas_xlsx()
    balancete()
    vendas_serial_excel()
    chamados_multilinha()
    forms_multipla_escolha()
    indicadores_longo()
    crm_export()
    forms_grade()
    notas_fiscais()
    folha_pagamento()
    extrato_banco_digital()
    vendas_pivot_export()
    for f in sorted(os.listdir(OUT)):
        print("%10d  %s" % (os.path.getsize(os.path.join(OUT, f)), f))


if __name__ == "__main__":
    main()
