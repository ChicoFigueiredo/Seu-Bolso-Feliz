//! Cache das leituras de um quadro para o outro. A janela redesenha a 60 quadros por
//! segundo; a `Consulta` só é chamada quando o pedido muda ou depois de uma decisão
//! (`limpar`). Erros também ficam em cache, para não martelar o banco.
//!
//! Quando **outro processo** escreve no inventário (o worker, em rajadas), o cache não é
//! esvaziado: a tela continua com o que tinha e as leituras que ela está usando são refeitas
//! numa thread, com outra conexão (`para_reler`/`aplicar`). Esvaziar tudo fazia a thread do
//! desenho refazer, a cada escrita, as consultas mais pesadas do banco (as contagens da barra,
//! o primeiro pedaço de cada tabela). Escrita do próprio usuário continua esvaziando na hora.

use std::collections::HashMap;
use std::sync::Arc;

use sbf_inventario::Consulta;
use sbf_inventario::Ref;
use sbf_inventario::consulta::{
    Area, Contagens, Filtro, Fonte, Item, Painel, PainelDeArea, PedidoDeTabela, Pergunta, Rastro,
    Tabela, TotalDoCiclo,
};

/// Resultado de leitura já pronto para desenhar: o erro vira texto.
pub type Lido<T> = Result<Arc<T>, String>;

/// Quantas linhas um pedaço traz.
pub const PEDACO: usize = 1000;

/// Uma tabela lida em pedaços: as primeiras linhas e o total.
#[derive(Debug, Clone)]
pub struct Carregada {
    pub tabela: Arc<Tabela>,
    pub total: usize,
}

/// Uma leitura da `Consulta`, com tudo o que é preciso para refazê-la (em segundo plano,
/// com outra conexão). É o que o cache guarda ao lado de cada resposta.
#[derive(Debug, Clone)]
pub enum Leitura {
    Tabela(PedidoDeTabela),
    Paginada(PedidoDeTabela),
    Item(Ref),
    Rastro(Ref),
    PorCiclo(Ref, Fonte, usize),
    Texto(Ref),
    VisaoGeral,
    Relatorio(Pergunta, Fonte, Filtro),
    PainelDaArea(Area, Filtro),
    Contagens,
}

/// De que fonte a resposta depende: o que uma escrita no `inventario.sqlite` pode mudar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dependencia {
    /// Só do inventário: refaz-se em segundo plano quando o worker escreve.
    Inventario,
    /// Só do livro-caixa: uma escrita no inventário não muda nada aqui.
    Livro,
    /// Das duas (ou não se sabe sem perguntar): esquece-se, e a próxima leitura refaz.
    Ambas,
}

impl Leitura {
    /// O nome da leitura, para a contagem de idas à `Consulta`.
    pub fn nome(&self) -> &'static str {
        match self {
            Leitura::Tabela(_) => "tabela",
            Leitura::Paginada(_) => "tabela_paginada",
            Leitura::Item(_) => "item",
            Leitura::Rastro(_) => "rastro",
            Leitura::PorCiclo(..) => "por_ciclo",
            Leitura::Texto(_) => "texto",
            Leitura::VisaoGeral => "visao_geral",
            Leitura::Relatorio(..) => "relatorio",
            Leitura::PainelDaArea(..) => "painel_da_area",
            Leitura::Contagens => "contagens",
        }
    }

    /// As mesmas regras de encaminhamento da [`crate::ConsultaComposta`].
    pub fn dependencia(&self) -> Dependencia {
        use crate::composta::{compartilhado, so_do_livro};
        let por_fonte = |f: &Fonte| match f {
            Fonte::LivroCaixa => Dependencia::Livro,
            Fonte::Inventario => Dependencia::Inventario,
        };
        let por_pedido = |p: &PedidoDeTabela| match p {
            PedidoDeTabela::Area { area, .. } => {
                if area.e_do_livro_caixa() {
                    Dependencia::Livro
                } else {
                    Dependencia::Inventario
                }
            }
            PedidoDeTabela::Ligados { de, tipo } => {
                if so_do_livro(de.tipo) || so_do_livro(*tipo) {
                    Dependencia::Livro
                } else {
                    Dependencia::Ambas
                }
            }
            PedidoDeTabela::ItensDoTotal { fonte, .. } => por_fonte(fonte),
        };
        match self {
            Leitura::Tabela(p) | Leitura::Paginada(p) => por_pedido(p),
            Leitura::Item(r) => {
                if so_do_livro(r.tipo) {
                    Dependencia::Livro
                } else if compartilhado(r.tipo) {
                    Dependencia::Ambas
                } else {
                    Dependencia::Inventario
                }
            }
            Leitura::Rastro(r) => {
                if so_do_livro(r.tipo) {
                    Dependencia::Livro
                } else {
                    Dependencia::Ambas
                }
            }
            Leitura::PorCiclo(_, f, _) | Leitura::Relatorio(_, f, _) => por_fonte(f),
            Leitura::PainelDaArea(a, _) => {
                if a.e_do_livro_caixa() {
                    Dependencia::Livro
                } else {
                    Dependencia::Inventario
                }
            }
            Leitura::Texto(_) | Leitura::VisaoGeral | Leitura::Contagens => Dependencia::Inventario,
        }
    }

    /// Faz a leitura. `linhas` só vale para a tabela em pedaços: quantas linhas trazer.
    pub fn ler(&self, c: &dyn Consulta, linhas: usize) -> Resposta {
        fn lido<T>(r: Result<T, sbf_inventario::consulta::ErroDeConsulta>) -> Lido<T> {
            r.map(Arc::new).map_err(|e| e.to_string())
        }
        match self {
            Leitura::Tabela(p) => Resposta::Tabela(lido(c.tabela(p))),
            Leitura::Paginada(p) => Resposta::Paginada(
                c.tabela_paginada(p, 0, linhas.max(PEDACO))
                    .map(|pg| Carregada {
                        tabela: Arc::new(pg.tabela),
                        total: pg.total,
                    })
                    .map_err(|e| e.to_string()),
            ),
            Leitura::Item(r) => Resposta::Item(lido(c.item(r))),
            Leitura::Rastro(r) => Resposta::Rastro(lido(c.rastro(r))),
            Leitura::PorCiclo(r, f, n) => Resposta::PorCiclo(lido(c.por_ciclo(r, *f, *n))),
            Leitura::Texto(r) => Resposta::Texto(lido(c.texto(r))),
            Leitura::VisaoGeral => Resposta::Painel(lido(c.visao_geral())),
            Leitura::Relatorio(p, f, filtro) => Resposta::Painel(lido(c.relatorio(*p, *f, filtro))),
            Leitura::PainelDaArea(a, filtro) => {
                Resposta::PainelDeArea(lido(c.painel_da_area(*a, filtro)))
            }
            Leitura::Contagens => Resposta::Contagens(lido(c.contagens())),
        }
    }
}

/// O que uma [`Leitura`] devolveu.
#[derive(Debug, Clone)]
pub enum Resposta {
    Tabela(Lido<Tabela>),
    Paginada(Result<Carregada, String>),
    Item(Lido<Option<Item>>),
    Rastro(Lido<Rastro>),
    PorCiclo(Lido<Vec<TotalDoCiclo>>),
    Texto(Lido<Option<String>>),
    Painel(Lido<Painel>),
    PainelDeArea(Lido<PainelDeArea>),
    Contagens(Lido<Contagens>),
}

#[derive(Debug)]
struct Entrada {
    resposta: Resposta,
    leitura: Leitura,
    /// O último quadro em que o desenho pediu esta leitura.
    visto: std::cell::Cell<u64>,
}

/// O que se refaz em segundo plano: a geração do cache de quando se pediu (se `limpar` rodou
/// no meio, o resultado não vale) e as leituras com as respectivas chaves.
#[derive(Debug)]
pub struct PedidoDeReleitura {
    pub geracao: u64,
    pub leituras: Vec<(String, Leitura, usize)>,
}

type Faltas = std::cell::RefCell<std::collections::BTreeMap<&'static str, u64>>;

#[derive(Debug, Default)]
pub struct Cache {
    entradas: HashMap<String, Entrada>,
    /// O número do quadro que está sendo desenhado (`proximo_quadro`).
    quadro: u64,
    /// Sobe a cada `limpar`: resposta de uma releitura de antes não entra.
    geracao: u64,
    /// Quantas vezes cada leitura foi à `Consulta` (e não ao cache), desde que a janela abriu.
    /// Sobrevive a `limpar`: é o que os testes e a medição usam para contar releituras.
    faltas: Faltas,
}

pub fn chave<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

impl Cache {
    /// Esquece tudo: a próxima leitura vai à `Consulta`.
    pub fn limpar(&mut self) {
        self.entradas.clear();
        self.geracao += 1;
    }

    /// Fecha o quadro que acabou de ser desenhado: o próximo desenho conta como outro.
    pub fn proximo_quadro(&mut self) {
        self.quadro += 1;
    }

    /// Quantas idas à `Consulta` houve por leitura (`tabela`, `item`, `contagens`...).
    pub fn faltas(&self) -> std::collections::BTreeMap<&'static str, u64> {
        self.faltas.borrow().clone()
    }

    /// O total de idas à `Consulta`.
    pub fn total_de_faltas(&self) -> u64 {
        self.faltas.borrow().values().sum()
    }

    /// Quantas leituras estão guardadas.
    pub fn tamanho(&self) -> usize {
        self.entradas.len()
    }

    /// O inventário mudou por fora. O que só depende dele e foi desenhado agora há pouco
    /// **continua valendo na tela** e volta aqui para ser refeito em segundo plano; o que
    /// depende das duas fontes é esquecido; o que é só do livro-caixa nada tem a ver com isso;
    /// o que ninguém desenhou nos últimos quadros sai do cache.
    pub fn para_reler(&mut self) -> PedidoDeReleitura {
        // Desenhado neste quadro ou no anterior (um quadro a mais de folga).
        let recente = self.quadro.saturating_sub(2);
        let mut leituras = Vec::new();
        self.entradas.retain(|k, e| match e.leitura.dependencia() {
            Dependencia::Livro => true,
            Dependencia::Ambas => false,
            Dependencia::Inventario => {
                if e.visto.get() < recente {
                    return false;
                }
                let linhas = match &e.resposta {
                    Resposta::Paginada(Ok(c)) => c.tabela.linhas.len(),
                    _ => 0,
                };
                leituras.push((k.clone(), e.leitura.clone(), linhas));
                true
            }
        });
        PedidoDeReleitura {
            geracao: self.geracao,
            leituras,
        }
    }

    /// Guarda o que a releitura trouxe, se nada limpou o cache desde o pedido. Devolve quantas
    /// respostas entraram.
    pub fn aplicar(&mut self, geracao: u64, respostas: Vec<(String, Resposta)>) -> usize {
        if geracao != self.geracao {
            return 0;
        }
        let mut n = 0;
        for (k, r) in respostas {
            if let Some(e) = self.entradas.get_mut(&k) {
                e.resposta = r;
                n += 1;
            }
        }
        n
    }
}

/// Conta uma ida à `Consulta` e a devolve para a chamada seguir.
fn contada<'c>(
    faltas: &Faltas,
    nome: &'static str,
    consulta: &'c dyn Consulta,
) -> &'c dyn Consulta {
    *faltas.borrow_mut().entry(nome).or_default() += 1;
    consulta
}

/// A `Consulta` com cache, para o tempo de um quadro.
pub struct Leitor<'a> {
    pub consulta: &'a dyn Consulta,
    pub cache: &'a mut Cache,
}

impl std::fmt::Debug for Leitor<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Leitor").finish_non_exhaustive()
    }
}

impl<'a> Leitor<'a> {
    pub fn novo(consulta: &'a dyn Consulta, cache: &'a mut Cache) -> Self {
        Self { consulta, cache }
    }

    /// A resposta guardada para `chave`; se não há, faz a leitura (só então vai à `Consulta`).
    fn obter(&mut self, chave: String, leitura: impl FnOnce() -> Leitura) -> &Resposta {
        let quadro = self.cache.quadro;
        let consulta = self.consulta;
        let faltas = &self.cache.faltas;
        let e = self.cache.entradas.entry(chave).or_insert_with(|| {
            let leitura = leitura();
            Entrada {
                resposta: leitura.ler(contada(faltas, leitura.nome(), consulta), 0),
                leitura,
                visto: std::cell::Cell::new(quadro),
            }
        });
        e.visto.set(quadro);
        &e.resposta
    }

    pub fn tabela(&mut self, pedido: &PedidoDeTabela) -> Lido<Tabela> {
        match self.obter(format!("tabela:{}", chave(pedido)), || {
            Leitura::Tabela(pedido.clone())
        }) {
            Resposta::Tabela(r) => r.clone(),
            _ => Err("leitura trocada no cache".to_owned()),
        }
    }

    /// A tabela em pedaços (`Consulta::tabela_paginada`), com pelo menos `minimo` linhas
    /// carregadas (ou todas, se a tabela tem menos). O pedaço novo entra no fim, sem copiar
    /// o que já estava carregado.
    pub fn carregada(
        &mut self,
        pedido: &PedidoDeTabela,
        minimo: usize,
    ) -> Result<Carregada, String> {
        let k = format!("pag:{}", chave(pedido));
        let consulta = self.consulta;
        let faltas = &self.cache.faltas;
        let quadro = self.cache.quadro;
        let e = self.cache.entradas.entry(k).or_insert_with(|| {
            let leitura = Leitura::Paginada(pedido.clone());
            Entrada {
                resposta: leitura.ler(contada(faltas, leitura.nome(), consulta), minimo),
                leitura,
                visto: std::cell::Cell::new(quadro),
            }
        });
        e.visto.set(quadro);
        let Resposta::Paginada(entrada) = &mut e.resposta else {
            return Err("leitura trocada no cache".to_owned());
        };
        if let Ok(c) = entrada {
            let carregadas = c.tabela.linhas.len();
            if carregadas < minimo.min(c.total) {
                let falta = (minimo.min(c.total) - carregadas).div_ceil(PEDACO) * PEDACO;
                match contada(faltas, "tabela_paginada", consulta)
                    .tabela_paginada(pedido, carregadas, falta)
                {
                    Ok(p) => {
                        c.total = p.total;
                        Arc::make_mut(&mut c.tabela).linhas.extend(p.tabela.linhas);
                    }
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
        entrada.clone()
    }

    pub fn item(&mut self, alvo: &Ref) -> Lido<Option<Item>> {
        match self.obter(format!("item:{}", chave(alvo)), || {
            Leitura::Item(alvo.clone())
        }) {
            Resposta::Item(r) => r.clone(),
            _ => Err("leitura trocada no cache".to_owned()),
        }
    }

    pub fn rastro(&mut self, alvo: &Ref) -> Lido<Rastro> {
        match self.obter(format!("rastro:{}", chave(alvo)), || {
            Leitura::Rastro(alvo.clone())
        }) {
            Resposta::Rastro(r) => r.clone(),
            _ => Err("leitura trocada no cache".to_owned()),
        }
    }

    pub fn por_ciclo(
        &mut self,
        alvo: &Ref,
        fonte: Fonte,
        ciclos: usize,
    ) -> Lido<Vec<TotalDoCiclo>> {
        match self.obter(
            format!("por_ciclo:{}", chave(&(alvo, fonte, ciclos))),
            || Leitura::PorCiclo(alvo.clone(), fonte, ciclos),
        ) {
            Resposta::PorCiclo(r) => r.clone(),
            _ => Err("leitura trocada no cache".to_owned()),
        }
    }

    pub fn texto(&mut self, achado: &Ref) -> Lido<Option<String>> {
        match self.obter(format!("texto:{}", chave(achado)), || {
            Leitura::Texto(achado.clone())
        }) {
            Resposta::Texto(r) => r.clone(),
            _ => Err("leitura trocada no cache".to_owned()),
        }
    }

    pub fn visao_geral(&mut self) -> Lido<Painel> {
        match self.obter("visao-geral".to_owned(), || Leitura::VisaoGeral) {
            Resposta::Painel(r) => r.clone(),
            _ => Err("leitura trocada no cache".to_owned()),
        }
    }

    /// Já há um pedaço desta tabela em cache?
    pub fn tem_pedaco(&self, pedido: &PedidoDeTabela) -> bool {
        self.cache
            .entradas
            .contains_key(&format!("pag:{}", chave(pedido)))
    }

    /// Guarda o primeiro pedaço de uma tabela lido em segundo plano.
    pub fn guardar_pedaco(
        &mut self,
        pedido: &PedidoDeTabela,
        r: Result<sbf_inventario::consulta::PaginaDeTabela, String>,
    ) {
        let c = r.map(|p| Carregada {
            tabela: Arc::new(p.tabela),
            total: p.total,
        });
        let entrada = Entrada {
            resposta: Resposta::Paginada(c),
            leitura: Leitura::Paginada(pedido.clone()),
            visto: std::cell::Cell::new(self.cache.quadro),
        };
        self.cache
            .entradas
            .insert(format!("pag:{}", chave(pedido)), entrada);
    }

    /// Guarda uma Visão geral lida em segundo plano.
    pub fn guardar_visao_geral(&mut self, r: Result<Painel, String>) {
        let entrada = Entrada {
            resposta: Resposta::Painel(r.map(Arc::new)),
            leitura: Leitura::VisaoGeral,
            visto: std::cell::Cell::new(self.cache.quadro),
        };
        self.cache
            .entradas
            .insert("visao-geral".to_owned(), entrada);
    }

    pub fn relatorio(&mut self, pergunta: Pergunta, fonte: Fonte, filtro: &Filtro) -> Lido<Painel> {
        match self.obter(
            format!("relatorio:{}", chave(&(pergunta, fonte, filtro))),
            || Leitura::Relatorio(pergunta, fonte, filtro.clone()),
        ) {
            Resposta::Painel(r) => r.clone(),
            _ => Err("leitura trocada no cache".to_owned()),
        }
    }

    /// Os números e as seções de uma área de Dinheiro.
    pub fn painel_da_area(&mut self, area: Area, filtro: &Filtro) -> Lido<PainelDeArea> {
        match self.obter(format!("painel_da_area:{}", chave(&(area, filtro))), || {
            Leitura::PainelDaArea(area, filtro.clone())
        }) {
            Resposta::PainelDeArea(r) => r.clone(),
            _ => Err("leitura trocada no cache".to_owned()),
        }
    }

    pub fn contagens(&mut self) -> Lido<Contagens> {
        match self.obter("contagens".to_owned(), || Leitura::Contagens) {
            Resposta::Contagens(r) => r.clone(),
            _ => Err("leitura trocada no cache".to_owned()),
        }
    }

    /// O nome de um item para a trilha e os títulos; cai na chave se não houver.
    pub fn rotulo(&mut self, alvo: &Ref) -> String {
        match self.item(alvo) {
            Ok(i) => match i.as_ref() {
                Some(item) => item.rotulo.clone(),
                None => alvo.chave.clone(),
            },
            Err(_) => alvo.chave.clone(),
        }
    }
}
