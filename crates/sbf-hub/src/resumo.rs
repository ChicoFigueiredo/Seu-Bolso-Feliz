//! O resumo das 8h (D18): um alerta `important` com o que vence hoje e o que está em atraso, só se
//! houver algo. `eventId` `resumo:AAAA-MM-DD` (o Gateway não duplica o mesmo dia). Com o PC
//! ligado mais tarde no mesmo dia, publica então; nunca o de um dia que já passou. Quando nada
//! mais vence hoje nem está atrasado, resolve o alerta do dia.
//!
//! O resumo é do ciclo **corrente** (revisão de 2026-12-02): soma só o que é dele, e o alerta
//! aponta para o card dele (`grupo/ciclos/ciclo-AAAA-MM`), não para um atrasado de ciclo antigo.
//!
//! Decisão pura: quem chama diz a data e a hora de São Paulo.

use serde_json::{Value, json};

use sbf_livro::Data;

use crate::formato::brl;
use crate::plano::VisaoDoCiclo;
use crate::telas::{GRUPO_DOS_CICLOS, Totais, id_da_tela_do_ciclo, totais};

/// A partir de que hora (São Paulo) o resumo sai.
pub const HORA_DO_RESUMO: u32 = 8;

/// O que a ponte já fez hoje (só em memória: o `eventId` do dia faz o Gateway dedupar um
/// reinício, e `ALREADY_RESOLVED` encerra o resto).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EstadoDoResumo {
    /// O dia do último resumo publicado.
    pub dia_publicado: Option<Data>,
    /// O `alertId` do Gateway desse resumo.
    pub alerta_id: Option<String>,
    /// O resumo do dia já foi resolvido.
    pub resolvido: bool,
}

/// O que fazer agora.
#[derive(Debug, Clone, PartialEq)]
pub enum Passo {
    /// Nada.
    Nada,
    /// Publicar este evento (o de `hoje`).
    Publicar(Value),
    /// Resolver este `alertId`.
    Resolver(String),
}

fn pendencias(t: &Totais) -> usize {
    t.em_atraso_n + t.vence_hoje_n
}

/// A frase do corpo: "3 vencem hoje · R$ 320,00; 1 em atraso".
#[must_use]
pub fn corpo(t: &Totais) -> String {
    let mut partes = Vec::new();
    if t.vence_hoje_n > 0 {
        let verbo = if t.vence_hoje_n == 1 {
            "vence"
        } else {
            "vencem"
        };
        partes.push(format!(
            "{} {verbo} hoje · {}",
            t.vence_hoje_n,
            brl(t.vence_hoje)
        ));
    }
    if t.em_atraso_n > 0 {
        partes.push(format!("{} em atraso", t.em_atraso_n));
    }
    partes.join("; ")
}

/// O evento do dia, com a rota do card do ciclo corrente (`ciclo`).
#[must_use]
pub fn evento(hoje: Data, ciclo: &sbf_livro::Ciclo, t: &Totais) -> Value {
    json!({
        "eventId": format!("resumo:{hoje}"),
        "severity": "important",
        "title": "Resumo do dia",
        "message": corpo(t),
        "ackRequired": false,
        "requestedPresentation": ["inbox", "push"],
        "target": {"route": format!("grupo/{GRUPO_DOS_CICLOS}/{}", id_da_tela_do_ciclo(ciclo))},
    })
}

/// Decide o próximo passo. `hoje` e `hora` são de São Paulo.
#[must_use]
pub fn decidir(v: &VisaoDoCiclo, hoje: Data, hora: u32, estado: &EstadoDoResumo) -> Passo {
    if hora < HORA_DO_RESUMO {
        return Passo::Nada;
    }
    let t = totais(v, hoje);
    if estado.dia_publicado == Some(hoje) {
        return match &estado.alerta_id {
            Some(id) if pendencias(&t) == 0 && !estado.resolvido => Passo::Resolver(id.clone()),
            _ => Passo::Nada,
        };
    }
    if pendencias(&t) > 0 {
        Passo::Publicar(evento(hoje, &v.ciclo, &t))
    } else {
        Passo::Nada
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::falso::linha_de_teste;
    use crate::plano::EstadoDaLinha;

    fn d(t: &str) -> Data {
        Data::de_iso(t).expect("data")
    }

    fn visao(linhas: Vec<crate::plano::LinhaDoHub>) -> VisaoDoCiclo {
        VisaoDoCiclo {
            ciclo: sbf_livro::Ciclo::da_data(d("2026-12-01"), sbf_livro::DiaDeCorte::PADRAO),
            linhas,
            outras: vec![],
            pausadas: vec![],
            entradas: crate::plano::EntradasDoHub::default(),
        }
    }

    fn com_pendencias() -> VisaoDoCiclo {
        let hoje = d("2026-12-01");
        let mut atraso = linha_de_teste("a1", "Luz", d("2026-11-25"), 12_000);
        atraso.estado = EstadoDaLinha::EmAtraso;
        visao(vec![
            atraso,
            linha_de_teste("h1", "Internet", hoje, 10_000),
            linha_de_teste("h2", "Água", hoje, 12_000),
            linha_de_teste("h3", "Gás", hoje, 10_000),
        ])
    }

    #[test]
    fn as_8h_publica_com_titulo_e_corpo_curtos() {
        let Passo::Publicar(e) = decidir(
            &com_pendencias(),
            d("2026-12-01"),
            8,
            &EstadoDoResumo::default(),
        ) else {
            panic!("devia publicar");
        };
        assert_eq!(e["eventId"], "resumo:2026-12-01");
        assert_eq!(e["severity"], "important");
        assert_eq!(e["title"], "Resumo do dia");
        assert_eq!(e["message"], "3 vencem hoje · R$ 320,00; 1 em atraso");
        assert_eq!(e["ackRequired"], false);
        // O alerta aponta para o card do ciclo corrente (20/11 a 19/12 é o ciclo 2026-11).
        assert_eq!(e["target"]["route"], "grupo/ciclos/ciclo-2026-11");
    }

    #[test]
    fn o_resumo_soma_so_o_ciclo_corrente() {
        // Uma atrasada de outro ciclo nem entra na visão (cada card é de um ciclo): só a de hoje.
        let v = visao(vec![linha_de_teste(
            "h1",
            "Internet",
            d("2026-12-01"),
            10_000,
        )]);
        let Passo::Publicar(e) = decidir(&v, d("2026-12-01"), 8, &EstadoDoResumo::default()) else {
            panic!("devia publicar");
        };
        assert_eq!(e["message"], "1 vence hoje · R$ 100,00");
    }

    #[test]
    fn antes_das_8h_nao_publica() {
        assert_eq!(
            decidir(
                &com_pendencias(),
                d("2026-12-01"),
                7,
                &EstadoDoResumo::default()
            ),
            Passo::Nada
        );
    }

    #[test]
    fn pc_ligado_as_10h_publica_o_do_dia_e_nunca_o_de_ontem() {
        let Passo::Publicar(e) = decidir(
            &com_pendencias(),
            d("2026-12-01"),
            10,
            &EstadoDoResumo::default(),
        ) else {
            panic!("devia publicar");
        };
        assert_eq!(e["eventId"], "resumo:2026-12-01");
        // Já publicado ontem: hoje publica o de hoje, não repete o de ontem.
        let ontem = EstadoDoResumo {
            dia_publicado: Some(d("2026-11-30")),
            alerta_id: Some("al0".into()),
            resolvido: false,
        };
        let Passo::Publicar(e) = decidir(&com_pendencias(), d("2026-12-01"), 9, &ontem) else {
            panic!("devia publicar");
        };
        assert_eq!(e["eventId"], "resumo:2026-12-01");
    }

    #[test]
    fn sem_nada_a_pagar_nao_ha_resumo() {
        assert_eq!(
            decidir(
                &visao(vec![]),
                d("2026-12-01"),
                9,
                &EstadoDoResumo::default()
            ),
            Passo::Nada
        );
        let proxima = visao(vec![linha_de_teste("p", "Aluguel", d("2026-12-10"), 100)]);
        assert_eq!(
            decidir(&proxima, d("2026-12-01"), 9, &EstadoDoResumo::default()),
            Passo::Nada
        );
    }

    #[test]
    fn publicado_o_mesmo_dia_nao_repete() {
        let feito = EstadoDoResumo {
            dia_publicado: Some(d("2026-12-01")),
            alerta_id: Some("al1".into()),
            resolvido: false,
        };
        assert_eq!(
            decidir(&com_pendencias(), d("2026-12-01"), 12, &feito),
            Passo::Nada
        );
    }

    #[test]
    fn resolve_quando_nada_mais_vence_nem_esta_atrasado() {
        let feito = EstadoDoResumo {
            dia_publicado: Some(d("2026-12-01")),
            alerta_id: Some("al1".into()),
            resolvido: false,
        };
        let tudo_pago = visao(vec![]);
        assert_eq!(
            decidir(&tudo_pago, d("2026-12-01"), 12, &feito),
            Passo::Resolver("al1".into())
        );
        let resolvido = EstadoDoResumo {
            resolvido: true,
            ..feito
        };
        assert_eq!(
            decidir(&tudo_pago, d("2026-12-01"), 13, &resolvido),
            Passo::Nada
        );
    }

    #[test]
    fn um_so_vencimento_fala_no_singular() {
        let t = Totais {
            vence_hoje_n: 1,
            vence_hoje: 5_000,
            ..Totais::default()
        };
        assert_eq!(corpo(&t), "1 vence hoje · R$ 50,00");
        let t = Totais {
            em_atraso_n: 2,
            ..Totais::default()
        };
        assert_eq!(corpo(&t), "2 em atraso");
    }
}
