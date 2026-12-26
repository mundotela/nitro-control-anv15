//! Contas de layout da Visão geral — puras, sem egui, testáveis.
//!
//! Regra: uma única largura de conteúdo, já descontada de
//! margens e barra de rolagem, e todas as linhas terminam na mesma borda
//! direita. Nenhuma posição dentro do gauge depende da largura da coluna:
//! o quadro de 200x188 multiplica por uma escala única `s`.

/// Largura do quadro do gauge em unidades de desenho.
pub const GAUGE_W: f32 = 200.0;
/// Altura do quadro do gauge em unidades de desenho.
pub const GAUGE_H: f32 = 188.0;
/// Escala máxima do gauge: quadro de ~320 px de largura.
pub const GAUGE_S_MAX: f32 = 1.6;
/// Espaço entre cartões e colunas de gauges/presets.
pub const GAP: f32 = 14.0;
/// Respiro interno dos cartões.
pub const PAD: f32 = 16.0;
/// Espaço horizontal entre as barras (24 px).
pub const GAP_BAR_X: f32 = 24.0;
/// Espaço vertical entre as linhas de barras (16 px).
pub const GAP_BAR_Y: f32 = 16.0;
/// Altura do quadro reservada ao título acima do gauge (px reais).
pub const TITLE_H: f32 = 20.0;
/// Distância fixa entre o título e o anel do gauge (10 a 16 px).
pub const TITLE_GAP: f32 = 12.0;

/// Ângulo do gauge em graus, a partir do topo, sentido horário, com o
/// eixo y para baixo: -135° + t·270° — mínimo aponta baixo-esquerda,
/// meio aponta para cima, máximo baixo-direita. Em coordenadas de tela
/// (x→direita, y→baixo) equivale a 135° + t·270° medidos de +x.
pub const ARC_START_DEG: f32 = 135.0;
pub const ARC_SWEEP_DEG: f32 = 270.0;

/// Ângulo único, compartilhado pelo fim do arco e pelo ponteiro.
/// `t` = fração do valor entre mín e máx, de 0 a 1.
pub fn gauge_angle(t: f32) -> f32 {
    (ARC_START_DEG + ARC_SWEEP_DEG * t).to_radians()
}

/// Pontos do ponteiro no quadro 200x188 × `s`: (cauda, ponta).
/// A ponta longa fica no lado do ângulo `t` (fim do arco); a cauda
/// curta, do lado oposto. (100,112)→(100,42) girado -135°+270°·t.
pub fn needle_points(s: f32, t: f32) -> ((f32, f32), (f32, f32)) {
    let a = gauge_angle(t);
    let dir = (a.cos(), a.sin());
    let cx = 100.0 * s;
    let cy = 100.0 * s;
    (
        (cx - dir.0 * 12.0 * s, cy - dir.1 * 12.0 * s),
        (cx + dir.0 * 58.0 * s, cy + dir.1 * 58.0 * s),
    )
}

/// Retângulo de layout em pixels da tela.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Cell {
    /// Borda direita — usada pelos testes de layout.
    #[cfg(test)]
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
}

/// Divide `w` a partir de `x` em `n` colunas iguais com `gap` entre elas.
/// A última coluna sempre termina exatamente em `x + w`.
pub fn columns(x: f32, w: f32, n: usize, gap: f32) -> Vec<Cell> {
    let col_w = (w - gap * (n.saturating_sub(1) as f32)) / n.max(1) as f32;
    (0..n)
        .map(|i| Cell {
            x: x + i as f32 * (col_w + gap),
            y: 0.0,
            w: col_w,
            h: 0.0,
        })
        .collect()
}

/// Geometria do gauge no quadro 200x188 multiplicada por `s`.
/// Todas as posições vêm do SVG do protótipo — nada depende da coluna.
#[derive(Clone, Copy, Debug)]
pub struct GaugeGeom {
    /// Centro do arco: (100,100) * s.
    pub cx: f32,
    pub cy: f32,
    /// Raio do arco grosso: 79 * s, espessura 12 * s.
    pub arc_r: f32,
    pub arc_w: f32,
    /// Raio do anel fino externo: 90 * s, espessura 3 * s.
    pub ring_r: f32,
    pub ring_w: f32,
    /// Miolo: raio 7 * s.
    pub hub_r: f32,
    /// Baselines: valor (100,158), unidade (100,176), limites (36/164,180).
    pub value_y: f32,
    pub unit_y: f32,
    pub lim_y: f32,
    pub lim_min_x: f32,
    pub lim_max_x: f32,
}

impl GaugeGeom {
    /// Todas as medidas do quadro 200x188 multiplicadas por `s`.
    pub fn new(s: f32) -> Self {
        Self {
            cx: 100.0 * s,
            cy: 100.0 * s,
            arc_r: 79.0 * s,
            arc_w: 12.0 * s,
            ring_r: 90.0 * s,
            ring_w: 3.0 * s,
            hub_r: 7.0 * s,
            value_y: 158.0 * s,
            unit_y: 176.0 * s,
            lim_y: 180.0 * s,
            lim_min_x: 36.0 * s,
            lim_max_x: 164.0 * s,
        }
    }

    /// Distância do número da escala ao anel — dividida por `s`,
    /// é constante para qualquer escala. Usada pelos testes.
    #[cfg(test)]
    pub fn arc_to_lim(&self) -> f32 {
        self.ring_r - self.lim_min_x
    }
}

/// Escala do gauge: cresce com a coluna até o quadro de ~320 px.
pub fn gauge_scale(col_w: f32) -> f32 {
    (col_w / GAUGE_W).clamp(0.4, GAUGE_S_MAX)
}

/// Plano da Visão geral para uma área de conteúdo `w` x `h`.
#[derive(Debug)]
pub struct Plan {
    /// Células de cada gauge (4 em paisagem, 2x2 em retrato).
    pub gauges: Vec<Cell>,
    /// Linha dos cinco presets.
    pub presets: Vec<Cell>,
    /// Cartão das seis barras (uma célula por barra, dentro do cartão).
    pub bars_card: Cell,
    pub bars: Vec<Cell>,
    /// Cartão "Este notebook".
    pub notebook: Cell,
    /// Cartão do histórico.
    pub history: Cell,
    /// Altura total necessária; se passar de `h`, a área rola.
    pub needed_h: f32,
}

/// Altura natural de um gauge: título + gap fixo + quadro escalado.
pub fn gauge_height(s: f32) -> f32 {
    TITLE_H + TITLE_GAP + GAUGE_H * s
}

/// Altura natural de uma barra: rótulo+nota, valor, trilho.
pub const BAR_H: f32 = 62.0;
/// Altura mínima dos cartões de baixo.
pub const BOTTOM_MIN: f32 = 220.0;
/// Altura estimada dos presets (medida na hora por causa da quebra).
pub const PRESETS_MIN: f32 = 60.0;

/// Calcula o plano para o conteúdo de largura `w` e altura visível `h`.
/// `presets_h` é a altura real medida dos cartões de preset.
/// A sobra de altura é distribuída: ~35% para a área dos gauges
/// (quadros centrados) e o resto para os cartões de baixo.
pub fn plan(w: f32, h: f32, presets_h: f32) -> Plan {
    let portrait = h > w;
    let gauge_cols = if portrait { 2 } else { 4 };
    let gauge_rows = if portrait { 2 } else { 1 };

    // Gauges: escala pela largura da célula, sem encostar no vizinho.
    let g_cells_w = columns(0.0, w, gauge_cols, GAP);
    let s = gauge_scale(g_cells_w[0].w);
    let gh = gauge_height(s);

    // Altura mínima de tudo para saber a sobra.
    let gauges_min = gauge_rows as f32 * gh + (gauge_rows - 1) as f32 * GAP;
    let bars_h = PAD * 2.0 + 2.0 * BAR_H + GAP_BAR_Y;
    let bottom_min = if portrait {
        2.0 * BOTTOM_MIN + GAP
    } else {
        BOTTOM_MIN
    };
    let needed_min = gauges_min + GAP + presets_h + GAP + bars_h + GAP + bottom_min;
    let extra = (h - needed_min).max(0.0);
    // Os cartões de baixo absorvem o resto da sobra automaticamente.
    let gauge_extra = extra * 0.35 / gauge_rows as f32;

    let mut gauges = Vec::new();
    let mut y = 0.0;
    for _ in 0..gauge_rows {
        for c in &g_cells_w {
            gauges.push(Cell {
                x: c.x,
                y,
                w: c.w,
                h: gh + gauge_extra,
            });
        }
        y += gh + gauge_extra + GAP;
    }
    y -= GAP;

    // Presets: mesma largura de conteúdo — mesma borda direita.
    y += GAP;
    let mut presets = columns(0.0, w, 5, GAP);
    for c in &mut presets {
        c.y = y;
        c.h = presets_h;
    }
    y += presets_h;

    // Cartão das barras: PAD por dentro, grade 3x2 com os gaps pedidos.
    y += GAP;
    let bars_inner_w = w - 2.0 * PAD;
    let bars_card = Cell {
        x: 0.0,
        y,
        w,
        h: bars_h,
    };
    let mut bars = Vec::new();
    let mut by = y + PAD;
    for _ in 0..2 {
        for c in columns(PAD, bars_inner_w, 3, GAP_BAR_X) {
            bars.push(Cell {
                x: c.x,
                y: by,
                w: c.w,
                h: BAR_H,
            });
        }
        by += BAR_H + GAP_BAR_Y;
    }
    y += bars_h;

    // Cartões de baixo: retrato empilha os dois na largura toda;
    // paisagem põe o notebook à esquerda e o histórico no resto.
    y += GAP;
    let bottom_y = y;
    let bottom_h = (h - bottom_y).max(bottom_min);
    let (notebook, history) = if portrait {
        (
            Cell {
                x: 0.0,
                y: bottom_y,
                w,
                h: bottom_h * 0.45,
            },
            Cell {
                x: 0.0,
                y: bottom_y + bottom_h * 0.45 + GAP,
                w,
                h: bottom_h * 0.55 - GAP,
            },
        )
    } else {
        // O notebook ocupa ~34% da largura e o histórico o resto.
        let nb_w = (w * 0.34).max(300.0);
        (
            Cell {
                x: 0.0,
                y: bottom_y,
                w: nb_w,
                h: bottom_h,
            },
            Cell {
                x: nb_w + GAP,
                y: bottom_y,
                w: w - nb_w - GAP,
                h: bottom_h,
            },
        )
    };
    let needed_h = bottom_y + bottom_h;

    Plan {
        gauges,
        presets,
        bars_card,
        bars,
        notebook,
        history,
        needed_h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LARGURAS: [f32; 4] = [
        1000.0 - 228.0 - 40.0,
        1366.0 - 228.0 - 40.0,
        1873.0 - 228.0 - 40.0,
        1041.0 - 228.0 - 40.0,
    ];

    /// A última célula de cada linha termina exatamente em `w`.
    fn borda_direita(w: f32, h: f32) {
        let p = plan(w, h, 70.0);
        // Gauges: por linha (em retrato são duas), a direita é `w`.
        let mut linhas: Vec<Vec<f32>> = Vec::new();
        for g in &p.gauges {
            if let Some(l) = linhas.iter_mut().find(|l| (l[0] - g.y).abs() < 0.01) {
                l.push(g.right());
            } else {
                linhas.push(vec![g.y, g.right()]);
            }
        }
        for l in &linhas {
            let r = l[1..].iter().copied().fold(0.0_f32, f32::max);
            assert!(
                (r - w).abs() < 0.01,
                "w={w}: linha de gauges termina em {r}"
            );
        }
        let pr = p.presets.iter().map(|c| c.right()).fold(0.0_f32, f32::max);
        assert!((pr - w).abs() < 0.01, "w={w}: presets terminam em {pr}");
        // Em paisagem o notebook é a coluna esquerda — não fecha em w.
        let retrato = p.notebook.w > w - 0.01;
        for (nome, r) in [
            ("barras", p.bars_card.right()),
            ("notebook", p.notebook.right()),
            ("historico", p.history.right()),
        ] {
            if !retrato && nome == "notebook" {
                continue;
            }
            assert!((r - w).abs() < 0.01, "w={w}: cartao {nome} termina em {r}");
        }
        // Dentro do cartão, a última barra de cada linha fecha em card-PAD.
        let inner_alvo = p.bars_card.right() - PAD;
        let mut linhas_b: Vec<Vec<f32>> = Vec::new();
        for b in &p.bars {
            if let Some(l) = linhas_b.iter_mut().find(|l| (l[0] - b.y).abs() < 0.01) {
                l.push(b.right());
            } else {
                linhas_b.push(vec![b.y, b.right()]);
            }
        }
        for l in &linhas_b {
            let r = l[1..].iter().copied().fold(0.0_f32, f32::max);
            assert!(
                (r - inner_alvo).abs() < 0.01,
                "w={w}: linha de barras termina em {r}, esperado {inner_alvo}"
            );
        }
    }

    #[test]
    fn todas_as_linhas_terminam_na_mesma_borda_direita() {
        for w in LARGURAS {
            borda_direita(w, 800.0);
            // Retrato: altura maior que largura.
            borda_direita(773.0, 1500.0);
        }
    }

    #[test]
    fn gauges_nao_se_sobrepoem() {
        for w in LARGURAS {
            let p = plan(w, 800.0, 70.0);
            for (i, a) in p.gauges.iter().enumerate() {
                for b in p.gauges.iter().skip(i + 1) {
                    let sobrepoe_x = a.x < b.right() && b.x < a.right();
                    let sobrepoe_y = a.y < b.y + b.h && b.y < a.y + a.h;
                    assert!(
                        !(sobrepoe_x && sobrepoe_y),
                        "w={w}: gauges {a:?} e {b:?} se sobrepoem"
                    );
                }
            }
        }
    }

    #[test]
    fn retrato_usa_2x2_e_largura_toda() {
        let p = plan(773.0, 1500.0, 70.0);
        assert_eq!(p.gauges.len(), 4);
        // 2x2: a primeira e a segunda linha começam em alturas diferentes.
        assert_eq!(p.gauges[0].y, p.gauges[1].y);
        assert!(p.gauges[0].y < p.gauges[2].y);
        assert_eq!(p.notebook.w, 773.0);
        assert_eq!(p.history.w, 773.0);
        assert!(p.notebook.y < p.history.y);
    }

    #[test]
    fn ponta_do_ponteiro_nas_posicoes_esperadas() {
        // Posições no quadro 200x188 com s=1: mínimo → baixo-esquerda,
        // meio → topo, máximo → baixo-direita.
        let casos = [
            (0.0, 59.0, 141.0),
            (0.25, 46.4, 77.8),
            (0.5, 100.0, 42.0),
            (0.75, 153.6, 77.8),
            (1.0, 141.0, 141.0),
        ];
        for (t, ex, ey) in casos {
            let ((bx, by), (tx, ty)) = needle_points(1.0, t);
            assert!(
                (tx - ex).abs() < 0.5 && (ty - ey).abs() < 0.5,
                "t={t}: ponta em ({tx:.1},{ty:.1}), esperado ({ex},{ey})"
            );
            // A cauda fica do lado oposto, a 12*s do centro.
            let d = ((bx - 100.0).powi(2) + (by - 100.0).powi(2)).sqrt();
            assert!((d - 12.0).abs() < 1e-3, "t={t}: cauda a {d:.1} do centro");
            let oposto = (tx - 100.0) * (bx - 100.0) + (ty - 100.0) * (by - 100.0);
            assert!(oposto < 0.0, "t={t}: cauda do mesmo lado da ponta");
        }
    }

    #[test]
    fn ponta_do_ponteiro_coincide_com_o_fim_do_arco() {
        // O arco vai de ARC_START_DEG até gauge_angle(t): a direção da
        // ponta tem que ser exatamente a do fim do arco, em qualquer s.
        for s in [0.5, 1.0, 1.6] {
            for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let (_, (tx, ty)) = needle_points(s, t);
                let a = (ty - 100.0 * s).atan2(tx - 100.0 * s);
                let diff = (a - gauge_angle(t)).rem_euclid(std::f32::consts::TAU);
                assert!(
                    diff.min(std::f32::consts::TAU - diff) < 1e-4,
                    "s={s} t={t}: direcao da ponta {a} != fim do arco {}",
                    gauge_angle(t)
                );
            }
        }
    }

    #[test]
    fn distancia_numero_ao_arco_e_constante_por_s() {
        for s in [0.5, 0.9, 1.0, 1.6] {
            let g = GaugeGeom::new(s);
            assert!((g.arc_to_lim() / s - 54.0).abs() < 1e-5, "s={s}");
        }
    }

    #[test]
    fn escala_do_gauge_respeita_o_teto() {
        assert_eq!(gauge_scale(320.0), 1.6);
        assert_eq!(gauge_scale(400.0), 1.6);
        assert!((gauge_scale(150.0) - 0.75).abs() < 1e-6);
    }
}
